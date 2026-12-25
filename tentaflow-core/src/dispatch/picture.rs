// ===== File: dispatch/picture.rs - a picture sent with a question, and the models that read one =====
//
// A picture is staged with the chunked upload of `documents` and taken over by the
// question that names it. From there it goes the way of a picture sent through
// `/v1`: the same routing and the same data protection. Nothing keeps it.
//
// Which model reads pictures is asked of the code that will run the question, so
// the screen, the check before the run and the run itself do not disagree.

use std::io::Cursor;

use base64::Engine;
use image::{ImageFormat, ImageReader};
use tentaflow_protocol::image_apps::{NoReader, PictureModel};
use tentaflow_protocol::{ProtocolError, SessionAuth};

use super::handlers::user_id_to_uuid;
use super::{documents, model_rights, HandlerContext};
use crate::agents::runtime::AgentRuntime;
use crate::api::openai::types::{ContentPart, ImageUrl, MessageContent};
use crate::auth::acl;
use crate::db::{repository, DbPool};
use crate::flow_engine::node_adapters::agent_block;
use crate::flow_engine::picture_turn::{way, Way};
use crate::flow_engine::types::{FlowDefinition, FlowNode};
use crate::services::catalog::{CatalogEntryKind, InputModality};
use crate::services::runtime::protection::PictureStop;

/// The limits the console shows. It spares a needless upload; these decide.
const MAX_BYTES: usize = 20 * 1024 * 1024;
/// A small file can say it holds a huge picture, and every model unpacks it whole.
const MAX_PIXELS: u64 = 64_000_000;

/// Why a question cannot carry its picture. The console translates the word in brackets.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub(super) enum Refusal {
    /// Not staged, not whole, used already, or staged by somebody else. One answer for all of
    /// them: which one it is would tell about an upload of another person.
    #[error("chat picture refused (gone)")]
    Gone,
    /// It is not known which message it belongs to.
    #[error("chat picture refused (message)")]
    Message,
    #[error("chat picture refused (size)")]
    Size,
    #[error("chat picture refused (pixels)")]
    Pixels,
    #[error("chat picture refused (format)")]
    Format,
    /// The model that would answer reads no pictures, or may not read this one.
    #[error("chat picture refused (model)")]
    Model,
}

#[derive(Debug)]
pub(super) struct Picture {
    bytes: Vec<u8>,
    mime: &'static str,
}

impl Picture {
    /// What the file says about itself is not asked: its name and type come from whoever sent it.
    fn check(bytes: Vec<u8>) -> Result<Self, Refusal> {
        if bytes.len() > MAX_BYTES {
            return Err(Refusal::Size);
        }
        let reader = ImageReader::new(Cursor::new(&bytes))
            .with_guessed_format()
            .map_err(|_| Refusal::Format)?;
        let mime = match reader.format() {
            Some(ImageFormat::Png) => "image/png",
            Some(ImageFormat::Jpeg) => "image/jpeg",
            Some(ImageFormat::WebP) => "image/webp",
            _ => return Err(Refusal::Format),
        };
        // Reads the header alone, so a picture too large to unpack is never unpacked.
        let (width, height) = reader.into_dimensions().map_err(|_| Refusal::Format)?;
        match u64::from(width) * u64::from(height) {
            0 => Err(Refusal::Format),
            pixels if pixels > MAX_PIXELS => Err(Refusal::Pixels),
            _ => Ok(Self { bytes, mime }),
        }
    }

    pub(super) fn bytes(&self) -> &[u8] {
        &self.bytes
    }

    /// The message of a person who asks `question` about the picture, as `/v1` would receive it.
    pub(super) fn asked_about(self, question: &str) -> MessageContent {
        let data = base64::engine::general_purpose::STANDARD.encode(&self.bytes);
        let text = (!question.trim().is_empty()).then(|| ContentPart::Text {
            text: question.to_owned(),
        });
        let picture = ContentPart::ImageUrl {
            image_url: ImageUrl {
                url: format!("data:{};base64,{data}", self.mime),
                // As a flow sends it, so a published application asks what its author tried out.
                detail: Some("auto".into()),
            },
        };
        MessageContent::Parts(text.into_iter().chain([picture]).collect())
    }
}

/// Takes over the picture staged as `upload`. `question` tells whether the request is one
/// message of a person, so it is known what the picture belongs to.
pub(super) fn take(ctx: &HandlerContext, upload: &str, question: bool) -> Result<Picture, Refusal> {
    let SessionAuth::UserSession { user_id, .. } = &ctx.session else {
        return Err(Refusal::Gone);
    };
    let bytes = documents::take_upload(upload, &user_id_to_uuid(user_id));
    let bytes = bytes.map_err(|_| Refusal::Gone)?;
    if !question {
        return Err(Refusal::Message);
    }
    Picture::check(bytes)
}

/// The model that answers in a flow.
#[derive(Debug, PartialEq, Eq)]
enum Answering {
    /// Set in the flow or in its agent, so nothing the asker chooses changes it.
    Set(String),
    /// The one the asker chooses, or this one when they choose none.
    Chosen(Option<String>),
    /// No model of the flow is given the picture.
    None,
}

fn setting<'a>(node: &'a FlowNode, key: &str) -> Option<&'a str> {
    let value = node.config.get(key)?.as_str()?.trim();
    (!value.is_empty()).then_some(value)
}

fn failed(error: impl std::fmt::Display) -> ProtocolError {
    ProtocolError::internal(format!("models that read pictures: {error}"))
}

/// The model of an `agent` block, by the order `agent_context` picks one in.
fn agent_model(db: &DbPool, agent_id: &str) -> Result<Answering, ProtocolError> {
    let Some(agent) = repository::get_agent(db, agent_id).map_err(failed)? else {
        return Ok(Answering::None);
    };
    if AgentRuntime::parse(&agent.runtime_json).map_err(failed)? != AgentRuntime::Llm {
        return Ok(Answering::None);
    }
    if let Some(model) = agent.model.filter(|model| !model.trim().is_empty()) {
        return Ok(Answering::Set(model));
    }
    let harness = agent.flow_id.filter(|id| !id.trim().is_empty());
    let harness = harness.as_deref().unwrap_or(agent_block::AGENT_RUN_FLOW_ID);
    let flow = repository::get_flow(db, harness).map_err(failed)?;
    let blocks = match &flow {
        Some(flow) => serde_json::from_str::<FlowDefinition>(&flow.flow_json).map_err(failed)?,
        None => return Ok(Answering::None),
    };
    let set = blocks
        .nodes
        .iter()
        .find_map(|node| match node.node_type.as_str() {
            "agent_context" => setting(node, "model").or_else(|| setting(node, "model_fallback")),
            "llm" => setting(node, "model"),
            _ => None,
        });
    if let Some(model) = set {
        return Ok(Answering::Set(model.to_owned()));
    }
    let conn = db.read().map_err(failed)?;
    let usual = crate::services_repo::models::default_llm_model(&conn).map_err(failed)?;
    Ok(Answering::Chosen(usual))
}

fn answering(db: &DbPool, flow: &FlowDefinition) -> Result<Answering, ProtocolError> {
    let block = |kind: &str| flow.nodes.iter().find(|node| node.node_type == kind);
    match way(flow) {
        Way::Unread => Ok(Answering::None),
        Way::OwnBlocks => {
            let set = block("vision_llm").and_then(|node| setting(node, "model"));
            Ok(match set {
                Some(model) => Answering::Set(model.to_owned()),
                None => Answering::Chosen(None),
            })
        }
        Way::WithQuestion => {
            if let Some(agent) = block("agent") {
                return match setting(agent, "agent_id") {
                    Some(id) => agent_model(db, id),
                    None => Ok(Answering::None),
                };
            }
            let Some(llm) = block("llm") else {
                return Ok(Answering::None);
            };
            Ok(match setting(llm, "model") {
                Some(model) => Answering::Set(model.to_owned()),
                None => Answering::Chosen(setting(llm, "model_fallback").map(str::to_owned)),
            })
        }
    }
}

/// Whether a question with a picture gets an answer as it stands, and what else could give one.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct Readers {
    pub(super) reads: bool,
    /// The models the person may ask instead, the one TentaFlow would take first.
    pub(super) models: Vec<PictureModel>,
    pub(super) refusal: Option<NoReader>,
}

impl Readers {
    fn refused(refusal: NoReader) -> Self {
        Self {
            reads: false,
            models: Vec::new(),
            refusal: Some(refusal),
        }
    }
}

struct Asker<'a> {
    ctx: &'a HandlerContext,
    user: String,
}

impl<'a> Asker<'a> {
    fn new(ctx: &'a HandlerContext) -> Result<Self, ProtocolError> {
        let user = model_rights::person(ctx);
        let user = user.ok_or_else(|| ProtocolError::bad_request("a user session is required"))?;
        Ok(Self { ctx, user })
    }

    async fn reads(&self, model: &str) -> Result<(), PictureStop> {
        let executor = self.ctx.state.router.executor();
        let executor = executor.ok_or(PictureStop::Unread)?;
        let org = self.ctx.org_context.as_ref().map(|org| org.org_id.as_str());
        executor.reads_pictures(model, &self.user, org).await
    }

    fn may_use(&self, model: &str) -> Result<bool, ProtocolError> {
        let conn = self.ctx.state.db.read().map_err(failed)?;
        acl::may_use_model(&conn, &self.user, model).map_err(failed)
    }

    /// Every model on this server that reads pictures and that the person may ask.
    async fn models(&self) -> Result<Result<Vec<PictureModel>, NoReader>, ProtocolError> {
        let snapshot = self.ctx.state.router.catalog_snapshot();
        let mut names = Vec::new();
        for entry in snapshot.advertised_entries() {
            // An alias stands in for a model only for whoever may not ask the model itself.
            let is_model = matches!(entry.kind, CatalogEntryKind::ServiceModel { .. });
            if entry.input_modalities.contains(&InputModality::Image)
                && !matches!(entry.kind, CatalogEntryKind::Flow { .. })
            {
                names.push((!is_model, entry.id.clone()));
            }
        }
        names.sort();
        let (mut models, mut why) = (Vec::new(), NoReader::NoModel);
        for (alias, name) in names {
            match self.reads(&name).await {
                Ok(()) if !self.may_use(&name)? => why = NoReader::NoRight,
                Ok(()) if alias && !models.is_empty() => {}
                Ok(()) => models.push(PictureModel { id: name }),
                Err(PictureStop::Unread) => {}
                Err(PictureStop::Version) if why == NoReader::NoModel => why = NoReader::Version,
                Err(PictureStop::Version) => {}
                Err(PictureStop::Policy) => return Ok(Err(NoReader::Policy)),
            }
        }
        Ok(if models.is_empty() {
            Err(why)
        } else {
            Ok(models)
        })
    }
}

/// The flow a request is answered by: the one it names, or one published under the model name.
fn flow_of(ctx: &HandlerContext, flow_id: Option<&str>, model: &str) -> Option<String> {
    if let Some(id) = flow_id {
        return Some(id.to_owned());
    }
    let snapshot = ctx.state.router.catalog_snapshot();
    let entry = snapshot.entries.iter().find(|entry| entry.id == model)?;
    match &entry.kind {
        CatalogEntryKind::Flow { flow_id, .. } => Some(flow_id.clone()),
        _ => None,
    }
}

/// What answers a question with a picture sent to `flow_id` and `model`. An empty model is the
/// one the flow takes by itself.
pub(super) async fn readers(
    ctx: &HandlerContext,
    flow_id: Option<&str>,
    model: &str,
) -> Result<Readers, ProtocolError> {
    let asker = Asker::new(ctx)?;
    let model = Some(model.trim()).filter(|model| !model.is_empty());
    let answering = match flow_of(ctx, flow_id, model.unwrap_or_default()) {
        Some(id) => {
            if flow_id.is_some() {
                model_rights::require_flow(ctx, &id)?;
            }
            let flow = repository::get_flow(&ctx.state.db, &id).map_err(failed)?;
            let flow = flow.ok_or_else(|| ProtocolError::not_found("the flow no longer exists"))?;
            let flow = serde_json::from_str(&flow.flow_json).map_err(failed)?;
            answering(&ctx.state.db, &flow)?
        }
        None => Answering::Chosen(None),
    };
    let named = match answering {
        Answering::None => return Ok(Readers::refused(NoReader::Flow)),
        Answering::Set(set) => {
            return Ok(match asker.reads(&set).await {
                Ok(()) => Readers {
                    reads: true,
                    models: Vec::new(),
                    refusal: None,
                },
                Err(PictureStop::Policy) => Readers::refused(NoReader::Policy),
                Err(PictureStop::Version) => Readers::refused(NoReader::Version),
                Err(PictureStop::Unread) => Readers::refused(NoReader::SetModel { model: set }),
            })
        }
        Answering::Chosen(usual) => model.map(str::to_owned).or(usual),
    };
    let reads = match &named {
        Some(name) => asker.reads(name).await.is_ok(),
        None => false,
    };
    let (models, refusal) = match asker.models().await? {
        Ok(models) => (models, None),
        Err(why) => (Vec::new(), (!reads).then_some(why)),
    };
    Ok(Readers {
        reads,
        models,
        refusal,
    })
}

/// Stops a question whose picture nothing would read, before it is asked. Without this the run
/// would fail with words that say nothing to a person, or answer as if there were no picture.
pub(super) async fn require_reader(
    ctx: &HandlerContext,
    flow_id: Option<&str>,
    model: &str,
) -> Result<(), Refusal> {
    match readers(ctx, flow_id, model).await {
        Ok(found) if found.reads => Ok(()),
        Ok(_) => Err(Refusal::Model),
        Err(error) => {
            tracing::warn!("chat picture: {}", error.message);
            Err(Refusal::Model)
        }
    }
}

#[cfg(test)]
#[path = "picture_tests.rs"]
mod tests;
