// ============ File: content.rs - Inspect user-visible content, model options and tool payloads before transport. ============

use super::super::{executor::DocumentInferRequest, local_cv::CameraCvRequest};
use super::{Error, Inspection, Part, Payload, Result, Texts, Vault};
use crate::api::openai::types::{
    ChatCompletionRequest, ContentPart, EmbeddingInput, EmbeddingRequest, MessageContent,
    RerankRequest, TTSRequest, ToolChoice, TranscriptionRequest,
};
use crate::compliance::governance::material::Kind;
use serde_json::{Map, Value};
use std::borrow::Cow;
use tentaflow_privacy::Mode;

pub(super) fn symbol(name: &str) -> Result<()> {
    if name.is_empty()
        || name.len() > 160
        || !name
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"_.:-".contains(&c))
    {
        return Err(Error::Review("invalid_protocol_field"));
    }
    Ok(())
}

pub(super) fn structure(
    batch: &mut Inspection,
    key: &str,
    value: &mut Value,
    mode: Mode,
) -> Result<()> {
    match value {
        Value::Array(values) => {
            for v in values {
                structure(batch, key, v, mode)?;
            }
        }
        Value::Object(object) => options(batch, object, mode)?,
        Value::String(text) => {
            let tag = key.to_lowercase().replace(['_', '-', ' '], "");
            match tag.as_str() {
                "secret" | "token" | "authorization" | "apikey" | "password" | "hasło"
                | "accesskey" | "accesstoken" | "base64" | "filedata" | "imageurl" | "audiourl"
                | "datauri" | "binary" => return Err(Error::Review("unsafe_field")),
                _ if crate::compliance::privacy::records::field_tag(key).is_some() => {
                    let category = crate::compliance::privacy::records::field_tag(key);
                    *text = batch.rewrite(text, mode, category, None)?.text;
                }
                _ => batch.text(text, mode, None)?,
            }
        }
        Value::Number(_)
            if matches!(
                key.to_lowercase().as_str(),
                "pesel" | "nip" | "phone" | "telefon" | "patient_id" | "card_number"
            ) =>
        {
            return Err(Error::Review("numeric_identifier"));
        }
        _ => {}
    }
    Ok(())
}

fn options(batch: &mut Inspection, values: &mut Map<String, Value>, mode: Mode) -> Result<()> {
    for (name, value) in values {
        symbol(name)?;
        structure(batch, name, value, mode)?;
    }
    Ok(())
}

pub(super) fn arguments(
    batch: &mut Inspection,
    args: &mut String,
    mode: Mode,
    vault: Option<&mut Vault>,
) -> Result<()> {
    if args.is_empty() {
        return Ok(());
    }
    *args = crate::compliance::privacy::records::Fields::default()
        .apply(batch, args, mode, vault, None)?;
    Ok(())
}

/// The fields of a call that hold a question for the sources of the person asking. Every other
/// field of these tools, and every field of any other tool, may reach something that is not a
/// search by Core: a name, an address, an id, a filter, or an instruction to a model.
fn question_fields(tool: &str) -> &'static [&'static str] {
    match tool {
        "core.knowledge_search" => &["query", "queries"],
        "flow.knowledge_ask" => &["question"],
        _ => &[],
    }
}

/// These questions in the arguments of a call.
pub(super) fn questions<'a>(tool: &str, call: &'a mut Value) -> Vec<&'a mut String> {
    let fields = question_fields(tool);
    let mut found = Vec::new();
    for (name, value) in call.as_object_mut().into_iter().flatten() {
        if !fields.contains(&name.as_str()) {
            continue;
        }
        let texts = match value {
            Value::Array(items) => items.as_mut_slice(),
            one => std::slice::from_mut(one),
        };
        found.extend(texts.iter_mut().filter_map(|text| match text {
            Value::String(text) => Some(text),
            _ => None,
        }));
    }
    found
}

/// A text and, when it is a record, the strings in it. The signs of JSON change how a longer
/// text looks from outside.
pub(crate) fn texts_in(raw: &str) -> Vec<Cow<'_, str>> {
    fn collect(value: Value, found: &mut Vec<Cow<'_, str>>) {
        match value {
            Value::String(text) => found.push(text.into()),
            Value::Array(values) => values.into_iter().for_each(|value| collect(value, found)),
            Value::Object(object) => object
                .into_iter()
                .for_each(|(_, value)| collect(value, found)),
            _ => {}
        }
    }
    let mut found = vec![raw.into()];
    if let Ok(record) = serde_json::from_str(raw) {
        collect(record, &mut found);
    }
    found
}

pub(crate) struct ServiceInput {
    pub text: String,
    pub frame: Option<String>,
}

impl ServiceInput {
    /// A record that a flow passes on, and not a sentence someone wrote.
    fn structured(&self) -> bool {
        self.text.trim_start().starts_with(['{', '[']) && !self.text.starts_with("[[TF_")
    }
}

impl Payload for ServiceInput {
    const KIND: &'static str = "service.call";
    const TEXT: bool = true;

    fn binary(&self) -> bool {
        self.frame.is_some()
    }

    fn material(&self, _: Texts) -> Vec<Part<'_>> {
        self.structured()
            .then(|| Part::text(&self.text))
            .into_iter()
            .collect()
    }

    fn texts(&self) -> Vec<Cow<'_, str>> {
        texts_in(&self.text)
    }

    fn protect(&mut self, batch: &mut Inspection, vault: &mut Vault) -> Result<()> {
        let mode = Mode::Pseudonymize;
        if self.structured() {
            self.text = batch.element(Kind::Text, |batch| {
                crate::compliance::privacy::records::Fields::default().apply(
                    batch,
                    &self.text,
                    mode,
                    Some(vault),
                    None,
                )
            })?;
            if let Some(frame) = &self.frame {
                let value: Value = serde_json::from_str(&self.text)?;
                if value.get("frame_ref").and_then(Value::as_str) != Some(frame) {
                    return Err(Error::Review("invalid_frame"));
                }
            }
        } else {
            batch.text(&mut self.text, mode, Some(vault))?;
        }
        Ok(())
    }
}

/// What a tool returned: data from outside the conversation.
fn is_answer(role: &str) -> bool {
    matches!(role, "tool" | "function")
}

impl Payload for ChatCompletionRequest {
    const KIND: &'static str = "chat";
    const TEXT: bool = true;

    fn binary(&self) -> bool {
        self.audio_input.is_some()||self.messages.iter().any(|m|m.audio.is_some()||
            matches!(&m.content,Some(MessageContent::Parts(parts)) if parts.iter().any(|part|!matches!(part,ContentPart::Text{..}))))
    }

    /// `response_format`, or the field of a vendor that constrains what the model may write.
    fn forces_form(&self) -> bool {
        self.response_format
            .as_ref()
            .is_some_and(|format| format.format_type != "text")
            || self.extra.iter().any(|(name, value)| {
                !value.is_null()
                    && matches!(
                        name.as_str(),
                        "guided_json"
                            | "guided_regex"
                            | "guided_choice"
                            | "guided_grammar"
                            | "structured_outputs"
                            | "structural_tag"
                            | "json_schema"
                            | "grammar"
                            | "regex"
                            | "ebnf"
                            | "format"
                    )
            })
    }

    fn material(&self, _: Texts) -> Vec<Part<'_>> {
        let mut found = Vec::new();
        for message in &self.messages {
            let answer = is_answer(&message.role);
            match &message.content {
                Some(MessageContent::Text(text)) if answer => found.push(Part::answer(text.into())),
                Some(MessageContent::Parts(parts)) => {
                    found.extend(parts.iter().filter_map(|part| match part {
                        ContentPart::Text { text } => answer.then(|| Part::answer(text.into())),
                        ContentPart::ImageUrl { image_url } => Part::image(&image_url.url),
                        ContentPart::InputAudio { input_audio } => {
                            Some(Part::encoded(Kind::Audio, &input_audio.data))
                        }
                    }));
                }
                _ => {}
            }
            if let Some(audio) = message
                .audio
                .as_ref()
                .filter(|audio| !audio.data.is_empty())
            {
                found.push(Part::encoded(Kind::Audio, &audio.data));
            }
        }
        found.extend(
            self.audio_input
                .iter()
                .map(|audio| Part::file(Kind::Audio, audio.as_slice())),
        );
        found
    }

    fn texts(&self) -> Vec<Cow<'_, str>> {
        let mut found = Vec::new();
        for message in &self.messages {
            match &message.content {
                Some(MessageContent::Text(text)) => found.push(Cow::from(text)),
                Some(MessageContent::Parts(parts)) => {
                    found.extend(parts.iter().filter_map(|part| match part {
                        ContentPart::Text { text } => Some(Cow::from(text)),
                        _ => None,
                    }));
                }
                None => {}
            }
            for call in message.tool_calls.iter().flatten() {
                found.extend(texts_in(&call.function.arguments));
            }
        }
        found
    }

    fn protect(&mut self, batch: &mut Inspection, vault: &mut Vault) -> Result<()> {
        let mode = Mode::Pseudonymize;
        self.user = None;
        self.memory_options = None;
        for message in &mut self.messages {
            if !matches!(
                message.role.as_str(),
                "user" | "system" | "assistant" | "developer" | "tool" | "function"
            ) {
                return Err(Error::Review("unknown_message_role"));
            }
            if let Some(name) = &message.name {
                symbol(name)?;
            }
            if message.role != "function" {
                message.name = None;
            }
            if let Some(id) = &message.tool_call_id {
                symbol(id)?;
            }
            if let Some(text) = &mut message.reasoning_content {
                batch.text(text, mode, None)?;
            }
            if let Some(audio) = &mut message.audio {
                if let Some(text) = &mut audio.transcript {
                    batch.text(text, mode, None)?;
                }
            }
            let visible = matches!(message.role.as_str(), "user" | "assistant");
            let answer = is_answer(&message.role);
            let mut screen = |text: &mut String| {
                if answer {
                    batch.element(Kind::Answer, |batch| batch.quoted(text, mode, vault))
                } else if visible {
                    batch.text(text, mode, Some(&mut *vault))
                } else {
                    batch.quoted(text, mode, vault)
                }
            };
            match &mut message.content {
                Some(MessageContent::Text(text)) => screen(text)?,
                Some(MessageContent::Parts(parts)) => {
                    for part in parts {
                        match part {
                            ContentPart::Text { text } => screen(text)?,
                            ContentPart::ImageUrl { image_url } => {
                                if !image_url.url.starts_with("data:image/") {
                                    return Err(Error::Review("untrusted_image_reference"));
                                }
                            }
                            ContentPart::InputAudio { input_audio } => symbol(&input_audio.format)?,
                        }
                    }
                }
                None => {}
            }
            for call in message.tool_calls.iter_mut().flatten() {
                symbol(&call.id)?;
                symbol(&call.function.name)?;
                symbol(&call.tool_type)?;
                let function = &mut call.function;
                if question_fields(&function.name).is_empty() {
                    arguments(batch, &mut function.arguments, mode, None)?;
                } else {
                    // A question asked before names data the way it is named in this call.
                    let mut args = vault.without_foreign(&function.arguments)?;
                    arguments(batch, &mut args, mode, Some(&mut *vault))?;
                    function.arguments = args;
                }
            }
        }
        for tool in self.tools.iter_mut().flatten() {
            symbol(&tool.tool_type)?;
            symbol(&tool.function.name)?;
            if let Some(description) = &mut tool.function.description {
                batch.text(description, mode, None)?;
            }
            if let Some(parameters) = &mut tool.function.parameters {
                structure(batch, "", parameters, mode)?;
            }
        }
        match &self.tool_choice {
            Some(ToolChoice::String(name)) => symbol(name)?,
            Some(ToolChoice::Object(choice)) => {
                symbol(&choice.tool_type)?;
                symbol(&choice.function.name)?;
            }
            None => {}
        }
        if let Some(format) = &mut self.response_format {
            symbol(&format.format_type)?;
            if let Some(schema) = &mut format.json_schema {
                structure(batch, "", schema, mode)?;
            }
            options(batch, &mut format.extra, mode)?;
        }
        if let Some(audio) = &self.audio {
            symbol(&audio.voice)?;
            symbol(&audio.format)?;
        }
        for modality in self.modalities.iter().flatten() {
            symbol(modality)?;
        }
        if let Some(reasoning) = &self.reasoning_effort {
            symbol(reasoning)?;
        }
        for stop in self.stop.iter_mut().flatten() {
            batch.text(stop, mode, None)?;
        }
        options(batch, &mut self.extra, mode)
    }
}

impl Payload for EmbeddingRequest {
    const KIND: &'static str = "embeddings";
    const TEXT: bool = true;
    fn binary(&self) -> bool {
        false
    }
    fn material(&self, texts: Texts) -> Vec<Part<'_>> {
        match (&self.input, texts) {
            (_, Texts::Questions) | (EmbeddingInput::Single(_), Texts::AsSent) => Vec::new(),
            (EmbeddingInput::Single(text), Texts::Stored) => vec![Part::text(text)],
            (EmbeddingInput::Multiple(items), _) => {
                items.iter().map(|text| Part::text(text)).collect()
            }
        }
    }
    fn texts(&self) -> Vec<Cow<'_, str>> {
        match &self.input {
            EmbeddingInput::Single(text) => vec![text.into()],
            EmbeddingInput::Multiple(items) => items.iter().map(Into::into).collect(),
        }
    }
    fn protect(&mut self, batch: &mut Inspection, _: &mut Vault) -> Result<()> {
        self.user = None;
        if let Some(format) = &self.encoding_format {
            symbol(format)?;
        }
        let texts = match &mut self.input {
            EmbeddingInput::Single(text) => std::slice::from_mut(text),
            EmbeddingInput::Multiple(items) => items.as_mut_slice(),
        };
        for text in texts {
            batch.element(Kind::Text, |batch| batch.text(text, Mode::Anonymize, None))?;
        }
        options(batch, &mut self.extra, Mode::Anonymize)
    }
}

impl Payload for RerankRequest {
    const KIND: &'static str = "rerank";
    const TEXT: bool = true;
    fn binary(&self) -> bool {
        false
    }
    fn material(&self, _: Texts) -> Vec<Part<'_>> {
        self.documents.iter().map(|text| Part::text(text)).collect()
    }
    fn texts(&self) -> Vec<Cow<'_, str>> {
        let mut found = vec![Cow::from(&self.query)];
        found.extend(self.documents.iter().map(Cow::from));
        found
    }
    fn protect(&mut self, batch: &mut Inspection, _: &mut Vault) -> Result<()> {
        batch.text(&mut self.query, Mode::Anonymize, None)?;
        for text in &mut self.documents {
            batch.element(Kind::Text, |batch| batch.text(text, Mode::Anonymize, None))?;
        }
        Ok(())
    }
}

impl Payload for TTSRequest {
    const KIND: &'static str = "speech.synthesis";
    const TEXT: bool = true;
    fn binary(&self) -> bool {
        false
    }
    fn material(&self, _: Texts) -> Vec<Part<'_>> {
        Vec::new()
    }
    fn texts(&self) -> Vec<Cow<'_, str>> {
        vec![(&self.input).into()]
    }
    fn protect(&mut self, batch: &mut Inspection, _: &mut Vault) -> Result<()> {
        symbol(&self.voice)?;
        if let Some(format) = &self.response_format {
            symbol(format)?;
        }
        if let Some(language) = &self.language {
            symbol(language)?;
        }
        batch.text(&mut self.input, Mode::Anonymize, None)
    }
}

impl Payload for TranscriptionRequest {
    const KIND: &'static str = "speech.transcription";
    const TEXT: bool = true;
    fn binary(&self) -> bool {
        true
    }
    fn material(&self, _: Texts) -> Vec<Part<'_>> {
        vec![Part::file(Kind::Audio, &*self.file)]
    }
    fn protect(&mut self, batch: &mut Inspection, _: &mut Vault) -> Result<()> {
        self.filename = match std::path::Path::new(&self.filename)
            .extension()
            .and_then(|v| v.to_str())
        {
            Some(ext) if ext.len() <= 8 && ext.bytes().all(|c| c.is_ascii_alphanumeric()) => {
                format!("audio.{ext}")
            }
            _ => "audio".into(),
        };
        if let Some(prompt) = &mut self.prompt {
            batch.text(prompt, Mode::Anonymize, None)?;
        }
        Ok(())
    }
}

impl Payload for crate::api::openai::comfyui::Text2ImgParams {
    const KIND: &'static str = "image.generate";
    const TEXT: bool = true;
    fn binary(&self) -> bool {
        false
    }
    fn material(&self, _: Texts) -> Vec<Part<'_>> {
        Vec::new()
    }
    fn texts(&self) -> Vec<Cow<'_, str>> {
        vec![(&self.prompt).into(), (&self.negative_prompt).into()]
    }
    fn protect(&mut self, batch: &mut Inspection, _: &mut Vault) -> Result<()> {
        batch.text(&mut self.prompt, Mode::Pseudonymize, None)?;
        batch.text(&mut self.negative_prompt, Mode::Pseudonymize, None)
    }
}

pub(crate) struct ImageInput {
    pub kind: &'static str,
    pub images: Vec<Part<'static>>,
}

impl Payload for ImageInput {
    const KIND: &'static str = "vision";
    const TEXT: bool = false;

    fn operation(&self) -> &'static str {
        self.kind
    }
    fn binary(&self) -> bool {
        true
    }
    fn material(&self, _: Texts) -> Vec<Part<'_>> {
        self.images.iter().map(Part::shared).collect()
    }
    fn protect(&mut self, _: &mut Inspection, _: &mut Vault) -> Result<()> {
        Err(Error::Review("binary_input"))
    }
}

impl Payload for DocumentInferRequest {
    const KIND: &'static str = "document.infer";
    const TEXT: bool = false;
    fn binary(&self) -> bool {
        true
    }
    fn material(&self, _: Texts) -> Vec<Part<'_>> {
        vec![Part::file(Kind::Page, self.image_bytes.as_slice())]
    }
    fn protect(&mut self, _: &mut Inspection, _: &mut Vault) -> Result<()> {
        Err(Error::Review("binary_input"))
    }
}

impl Payload for CameraCvRequest {
    const KIND: &'static str = "vision";
    const TEXT: bool = false;

    fn operation(&self) -> &'static str {
        use super::super::local_cv::CameraCvOpLocal;
        match &self.op {
            CameraCvOpLocal::Detect { .. } => "vision.detect",
            CameraCvOpLocal::Ocr { .. } => "vision.ocr",
            CameraCvOpLocal::ClassifyState { .. } => "vision.classify",
        }
    }

    fn binary(&self) -> bool {
        true
    }
    fn material(&self, _: Texts) -> Vec<Part<'_>> {
        use super::super::local_cv::CameraCvOpLocal;
        let frames = match &self.op {
            CameraCvOpLocal::Detect { frames, .. } => frames.as_slice(),
            CameraCvOpLocal::Ocr { crop, .. } | CameraCvOpLocal::ClassifyState { crop, .. } => {
                std::slice::from_ref(crop)
            }
        };
        frames
            .iter()
            .map(|frame| Part::frame(&*frame.data, frame.width, frame.height))
            .collect()
    }
    fn protect(&mut self, _: &mut Inspection, _: &mut Vault) -> Result<()> {
        Err(Error::Review("binary_input"))
    }
}

#[cfg(test)]
mod tests {
    use super::super::{Access, Binding, Order};
    use super::*;
    use crate::compliance::governance::excerpts::tests::{project, withdraw};
    use crate::compliance::governance::excerpts::Excerpts;
    use crate::db::DbPool;
    use crate::flow_engine::dispatcher::{FlowActor, FlowOrigin};
    use crate::flow_engine::node_adapter::test_support::stub_ctx;
    use crate::flow_engine::node_adapter::ExecutionContext as Run;
    use crate::inference::artifact::Version;
    use crate::services::org::DEFAULT_ORG_ID as ORG;
    use crate::services::runtime::context::ExecutionContext;
    use crate::services::runtime::executor::ExecutorError;
    use serde_json::json;

    const NAME: &str = "Søren Åström";

    #[test]
    fn only_a_question_to_the_sources_of_the_person_may_hold_a_marker() {
        let held = |tool: &str| {
            let mut call = json!({
                "query": "a", "queries": ["b", {"query": "c"}], "question": "d", "focus": "e",
                "source": "f", "sources": ["g"], "source_ids": ["h"], "top_k": 5, "to": "i"
            });
            let mut held: Vec<_> = questions(tool, &mut call)
                .into_iter()
                .map(std::mem::take)
                .collect();
            held.sort();
            held
        };
        assert_eq!(held("core.knowledge_search"), ["a", "b"]);
        assert_eq!(held("flow.knowledge_ask"), ["d"]);
        for tool in [
            "core.knowledge_digest",
            "core.agent_spawn",
            "flow.other",
            "contacts.find",
        ] {
            assert!(held(tool).is_empty(), "{tool}");
        }
    }

    /// A person of an organization who may read a new project.
    fn reader(root: &std::path::Path) -> (DbPool, String, String, Run) {
        let user = format!("reader-{}", uuid::Uuid::new_v4());
        let project = project(root, ORG, &user);
        let db = crate::db::init(std::path::Path::new(":memory:")).unwrap();
        db.write()
            .unwrap()
            .execute_batch(&format!(
                "INSERT INTO user_accounts(id,username,password_hash) VALUES('{user}','r','x');
                 INSERT INTO org_memberships(org_id,user_id,role_id,granted_at,granted_by)
                 SELECT '{ORG}','{user}',role_id,datetime('now'),'test' FROM roles
                 WHERE name='org_admin';"
            ))
            .unwrap();
        let mut run = stub_ctx();
        run.org_id = Some(ORG.into());
        run.user_id = Some(user.clone());
        (db, user, project, run)
    }

    /// Sends `messages` through the real check, and gives what a model of this node reads.
    fn sent(
        db: &DbPool,
        user: &str,
        excerpts: &Excerpts,
        messages: Value,
    ) -> (ChatCompletionRequest, Access) {
        let mut ctx = ExecutionContext::new(None, FlowOrigin::Chat, FlowActor::user(user));
        ctx.org_id = Some(ORG.into());
        ctx.lineage.excerpts = excerpts.clone();
        let order = Order {
            db: db.clone(),
            ctx,
            destination: Binding {
                service: "embedded/reader".into(),
                remote_service: None,
                model: "reader".into(),
                node: "node-test".into(),
                local: true,
                managed: true,
                loaded: Some(Version {
                    value: "v1".into(),
                    source: "sha256",
                }),
            },
            node: "node-test".into(),
        };
        let request = json!({"model": "reader", "messages": messages});
        let request = serde_json::from_value(request).unwrap();
        tokio::task::block_in_place(|| order.open(request)).unwrap()
    }

    /// What is left of `message` as the answer of the model, or the code of the refusal.
    async fn answered(access: Access, message: Value) -> std::result::Result<Value, &'static str> {
        let reply = json!({
            "id": "a", "object": "chat.completion", "created": 1, "model": "reader",
            "choices": [{"index": 0, "finish_reason": "stop", "message": message}]
        });
        let reply = serde_json::from_value(reply).unwrap();
        match access.chat(None, Ok(reply)).await {
            Ok(answer) => Ok(serde_json::to_value(&answer.choices[0].message).unwrap()),
            Err(ExecutorError::Protection(code)) => Err(code),
            Err(error) => panic!("{error}"),
        }
    }

    fn call(id: &str, tool: &str, arguments: Value) -> Value {
        json!({"id": id, "type": "function",
               "function": {"name": tool, "arguments": arguments.to_string()}})
    }

    fn calls(calls: Value) -> Value {
        json!({"role": "assistant", "content": null, "tool_calls": calls})
    }

    /// The owner asked why an answer hides from them the people of their own project.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    #[ignore = "requires the pinned local classifier and ONNX Runtime"]
    async fn data_of_an_open_project_is_hidden_from_the_model_and_shown_to_the_person() {
        const EMAIL: &str = "soren@example.com";
        const FOREIGN: &str = "gamze@example.com";
        let root = tempfile::tempdir().unwrap();
        let (db, user, project, run) = reader(root.path());
        let handle = format!("project:{project}");
        let found = json!({"hits": [{
            "handle": handle,
            "snippet": format!("Nazywam się {NAME}, adres {EMAIL}."),
        }]})
        .to_string();
        let excerpts = Excerpts::default();
        excerpts.quote_fields(&run, &[handle].into(), &found, "snippet");
        let ask = || {
            let messages = json!([
                {"role": "user", "content": "Kto podpisał umowę?"},
                calls(json!([call("c1", "core.knowledge_search", json!({})),
                             call("c2", "contacts.find", json!({}))])),
                {"role": "tool", "tool_call_id": "c1", "content": found},
                {"role": "tool", "tool_call_id": "c2", "content": format!("adres {FOREIGN}")},
            ]);
            let (sent, access) = sent(&db, &user, &excerpts, messages);
            let given = sent.texts().join("\n");
            assert!([NAME, EMAIL, FOREIGN]
                .iter()
                .all(|data| !given.contains(data)));
            let markers: Vec<_> = tentaflow_privacy::markers(&given).collect();
            (markers.join(", "), access)
        };

        // The model answers with every marker it was given.
        let (every, access) = ask();
        let answer = answered(access, json!({"role": "assistant", "content": every})).await;
        let answer = answer.unwrap()["content"].as_str().unwrap().to_owned();
        assert!(answer.contains(NAME) && answer.contains(EMAIL), "{answer}");
        assert!(!answer.contains(FOREIGN) && answer.contains(tentaflow_privacy::MASK));

        // Access is lost while the model works: nothing it says is shown, in whatever form.
        let retold = "Umowę podpisał zarząd.";
        let search = call("c3", "core.knowledge_search", json!({"query": "zarząd"}));
        let waiting: Vec<_> = [
            json!({"role": "assistant", "content": retold}),
            json!({"role": "assistant", "content": "", "reasoning_content": retold}),
            json!({"role": "assistant", "content": retold, "tool_calls": [search]}),
        ]
        .into_iter()
        .map(|message| (ask().1, message))
        .collect();
        withdraw(&project, &user);
        for (access, message) in waiting {
            assert_eq!(answered(access, message).await, Err("access_denied"));
        }
        std::mem::forget(root);
    }

    /// The question of a person about somebody by name ended with a refusal as soon as the model
    /// put that name to a search.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    #[ignore = "requires the pinned local classifier and ONNX Runtime"]
    async fn a_model_can_search_for_somebody_it_knows_only_by_a_marker() {
        let root = tempfile::tempdir().unwrap();
        let (db, user, _, run) = reader(root.path());
        let excerpts = Excerpts::default();
        let question =
            json!({"role": "user", "content": format!("Nazywam się {NAME}. Co podpisałem?")});
        let marker_in = |request: &ChatCompletionRequest| {
            let texts = request.texts().join("\n");
            assert!(!texts.contains(NAME));
            tentaflow_privacy::markers(&texts)
                .map(str::to_owned)
                .collect::<Vec<_>>()
        };
        let ask = || {
            let (sent, access) = sent(&db, &user, &excerpts, json!([question]));
            (marker_in(&sent).remove(0), access)
        };

        for (tool, field) in [
            ("core.knowledge_search", "query"),
            ("flow.knowledge_ask", "question"),
        ] {
            let (marker, access) = ask();
            let searched = call("c1", tool, json!({field: format!("umowa, {marker}")}));
            let answer = answered(access, calls(json!([searched]))).await.unwrap();
            let args = answer["tool_calls"][0]["function"]["arguments"].as_str();
            let args = args.unwrap().to_owned();
            assert!(
                !args.contains(NAME),
                "the call that is stored holds no data"
            );
            let asked: Value = serde_json::from_str(&args).unwrap();
            let asked = asked[field].as_str().unwrap();
            let read = excerpts.question(&run, asked);
            assert_eq!(read.here(), format!("umowa, {NAME}"));

            // The model reads its own call with the marker that the question has.
            let messages = json!([question, answer,
                {"role": "tool", "tool_call_id": "c1", "content": "{\"hits\":[]}"}]);
            let (again, access) = sent(&db, &user, &excerpts, messages.clone());
            let markers = marker_in(&again);
            assert!(markers.len() > 1 && markers.iter().all(|marker| *marker == markers[0]));
            let said = json!({"role": "assistant", "content": format!("{} nic.", markers[0])});
            let said = answered(access, said).await.unwrap();
            assert_eq!(said["content"], format!("{NAME} nic."));

            // The next question of the conversation is another run, which was lent nothing.
            let (later, _) = sent(&db, &user, &Excerpts::default(), messages);
            assert_eq!(marker_in(&later).len(), 1);
        }

        // Any other place is refused: names, ids, instructions, and every other tool.
        for (tool, field) in [
            ("core.knowledge_search", "source"),
            ("flow.knowledge_ask", "sources"),
            ("core.knowledge_digest", "focus"),
            ("core.agent_spawn", "prompt"),
            ("contacts.find", "query"),
        ] {
            let (marker, access) = ask();
            let refused = call("c1", tool, json!({"query": "umowa", field: marker}));
            let refused = answered(access, calls(json!([refused]))).await;
            assert_eq!(refused, Err("unexpected_marker"), "{tool}");
        }
        std::mem::forget(root);
    }
}
