// ============ File: protection.rs - Authorize the resolved target, protect the actual model input, and account for its lifetime. ============

mod content;
pub(crate) mod delegated;
pub(crate) mod forward;
mod reply;

pub(crate) use content::{texts_in, ImageInput, ServiceInput};

use super::context::ExecutionContext;
use super::executor::{DocumentInferRequest, ExecutorError};
use super::target::ResolvedExecutionTarget;
use crate::compliance::governance::{
    attachments::Attachments,
    jobs::{resolve_org, Attempt, Evidence, Trace},
    material::{self, Part, Sound, Texts},
    policy, Error, Result,
};
use crate::compliance::privacy::inspection::{inspect, Inspection, Vault};
use crate::db::DbPool;
use crate::flow_engine::dispatcher::FlowActor;
use crate::inference::artifact::Version;
use crate::services::document::READING;
use crate::services::handles_cache::BackendHandle;
use rusqlite::{params, OptionalExtension};
use std::borrow::Cow;
use tentaflow_privacy::markers;
use tentaflow_protocol::compliance::{ModelPin, TaskInput};

pub(crate) trait Payload: Send + 'static {
    const KIND: &'static str;
    const TEXT: bool;
    fn operation(&self) -> &'static str {
        Self::KIND
    }
    fn binary(&self) -> bool;
    /// The caller demands an answer in a form a program reads. Such an answer is no ordinary
    /// text, whatever it looks like, so no data is put back into it.
    fn forces_form(&self) -> bool {
        false
    }
    /// The data handed to the model, as opposed to what someone asks of it. `protect` checks
    /// the same texts in the same order as elements of the `Inspection`.
    fn material(&self, texts: Texts) -> Vec<Part<'_>>;
    /// The texts in which a file attached to a message may stand.
    fn texts(&self) -> Vec<Cow<'_, str>> {
        Vec::new()
    }
    fn protect(&mut self, inspection: &mut Inspection, vault: &mut Vault) -> Result<()>;
}

struct Binding {
    service: String,
    remote_service: Option<i64>,
    model: String,
    node: String,
    local: bool,
    managed: bool,
    loaded: Option<Version>,
}

pub(crate) fn local_endpoint(endpoint: &str) -> bool {
    url::Url::parse(endpoint).is_ok_and(|url| {
        matches!(url.scheme(), "http" | "https")
            && match url.host() {
                Some(url::Host::Ipv4(addr)) => addr.is_loopback(),
                Some(url::Host::Ipv6(addr)) => addr.is_loopback(),
                Some(url::Host::Domain("localhost")) => true,
                _ => false,
            }
    })
}

impl Binding {
    fn resolve(target: &ResolvedExecutionTarget, node: &str) -> Option<Self> {
        match target {
            ResolvedExecutionTarget::Flow { .. } => None,
            ResolvedExecutionTarget::Local {
                model_name,
                service_id,
                handle,
            } => {
                let local = match handle {
                    BackendHandle::Embedded { .. } | BackendHandle::Quic(_) => true,
                    BackendHandle::Http(client) => local_endpoint(client.url()),
                };
                Some(Self {
                    service: service_id.to_string(),
                    remote_service: None,
                    model: model_name.clone(),
                    node: node.to_owned(),
                    local,
                    managed: matches!(handle, BackendHandle::Embedded { .. }),
                    loaded: None,
                })
            }
            ResolvedExecutionTarget::MeshForward {
                node_id,
                service_id,
                model_name,
            } => Some(Self {
                service: format!("{node_id}/{service_id}"),
                remote_service: Some(*service_id),
                model: model_name.clone(),
                node: node_id.clone(),
                local: false,
                managed: false,
                loaded: None,
            }),
        }
    }

    fn proof(&mut self, conn: &rusqlite::Connection, org: &str) -> Result<Option<ModelPin>> {
        let binding = policy::pin(conn, org, &self.service, &self.model)?;
        if let Ok(service_id) = self.service.parse::<i64>() {
            let method: Option<String> = conn
                .query_row(
                    "SELECT deploy_method FROM services WHERE id=?1",
                    params![service_id],
                    |r| r.get(0),
                )
                .optional()?;
            self.local &= method.as_deref().map_or(self.managed, |m| m != "external");
        }
        if let Some(version) = &self.loaded {
            if binding
                .as_ref()
                .is_some_and(|p| p.model_version != version.value)
            {
                return Err(Error::Review("model_version_conflict"));
            }
            return Ok(Some(ModelPin {
                service_id: self.service.clone(),
                model_id: self.model.clone(),
                model_version: version.value.clone(),
                source: version.source.to_owned(),
            }));
        }
        Ok(binding)
    }
}

async fn loaded_model(target: &ResolvedExecutionTarget, kind: &str) -> Option<Version> {
    let ResolvedExecutionTarget::Local {
        model_name,
        handle: BackendHandle::Embedded { engine_id, .. },
        ..
    } = target
    else {
        return None;
    };
    match kind {
        "chat" if engine_id == crate::vision::DOCUMENT_PARSER_ENGINE => {
            crate::vision::document_parser(model_name).map(|parser| parser.version().clone())
        }
        "chat" => crate::inference::shared_inference_manager()
            .read()
            .await
            .version(model_name),
        "speech.synthesis" => crate::tts::shared_tts_manager()
            .read()
            .await
            .version(engine_id, model_name),
        "speech.transcription" => crate::stt::shared_stt_manager()
            .read()
            .await
            .artifact
            .clone(),
        "vision.ocr" if matches!(engine_id.as_str(), "onnx-ocr" | "apple-ocr") => {
            let runner = crate::vision::get_ocr_runner()?;
            let (_, value, source) = runner.model_identity().ok()?;
            Some(Version { value, source })
        }
        #[cfg(feature = "vision-ort")]
        "vision.ocr" | "vision.detect" | "vision.classify" if engine_id == "onnx-cv" => {
            let pool = crate::db::global_pool()?;
            let row = crate::db::repository::get_vision_model(&pool, model_name).ok()??;
            Some(Version {
                value: row.sha256,
                source: "sha256",
            })
        }
        #[cfg(feature = "inference-vision-gpu")]
        "vision.ocr" | "vision.detect" | "vision.classify" => {
            crate::vision::runners::model_version(engine_id).await
        }
        "embeddings" | "rerank" => {
            #[cfg(feature = "inference-mlx")]
            if matches!(engine_id.as_str(), "jina-embed-mlx" | "jina-rerank-mlx") {
                return crate::inference::mlx_swift_bridge::EMBEDDER_VERSION
                    .read()
                    .clone();
            }
            #[cfg(feature = "inference-llamacpp")]
            if let Some(version) = crate::inference::llama_aux::version(engine_id).await {
                return Some(version);
            }
            // Without an embedder of its own, an engine embeds with its generation model.
            if kind != "embeddings" {
                return None;
            }
            crate::inference::shared_inference_manager()
                .read()
                .await
                .version(model_name)
        }
        _ => None,
    }
}

struct Invocation {
    /// The request was checked for personal data, and so is the answer.
    examined: bool,
    db: DbPool,
    trace: Trace,
    operation: String,
    inputs: Vec<TaskInput>,
    actor: FlowActor,
    revision: i64,
    vault: Vault,
    /// See `Payload::forces_form`.
    forced_form: bool,
    attempt: Attempt,
    remote: Option<forward::Target>,
}

pub(crate) struct Access(Option<Invocation>);

fn deny(error: Error) -> ExecutorError {
    let code = match error {
        Error::Review(code) => code,
        Error::Denied => "access_denied",
        Error::Invalid(_) => "invalid_input",
        Error::Conflict => "evidence_conflict",
        _ => "evidence_unavailable",
    };
    tracing::warn!(reason = code, "model call stopped by data protection");
    ExecutorError::Protection(code)
}

struct Order {
    db: DbPool,
    ctx: ExecutionContext,
    destination: Binding,
    node: String,
}

impl Order {
    fn open<T: Payload>(mut self, mut payload: T) -> Result<(T, Access)> {
        let db = self.db;
        let ctx = self.ctx;
        let mut trace = Trace::resolve(
            &db,
            &self.node,
            ctx.org_id.as_deref(),
            &ctx.actor,
            ctx.origin,
            &ctx.lineage,
        )?;
        if let Some(permit) = &ctx.forwarded {
            permit.correlate(&db, &mut trace)?;
        }
        let dest = &mut self.destination;
        let (mode, revision, proof) = {
            let conn = db.read().map_err(|_| Error::Unavailable)?;
            let (mode, revision) = policy::current(&conn, &trace.org)?;
            let proof = dest.proof(&conn, &trace.org)?;
            (mode, revision, proof)
        };
        let mut inputs = ctx.lineage.resolve_inputs(&db, &trace)?;
        let operation = ctx.operation_id;
        let mut evidence = Evidence {
            operation_id: operation.clone(),
            parent_operation: ctx.lineage.parent_operation.clone(),
            kind: ctx.task_kind.unwrap_or_else(|| payload.operation()).into(),
            model: dest.model.clone(),
            version: proof
                .as_ref()
                .map(|p| p.model_version.clone())
                .unwrap_or_else(|| "unresolved".into()),
            version_source: proof
                .as_ref()
                .map(|p| p.source.clone())
                .unwrap_or_else(|| "unresolved".into()),
            role: "primary".into(),
            node: dest.node.clone(),
            inputs: inputs.clone(),
            personal: "unknown".into(),
        };
        let begin = |evidence| match &ctx.forwarded {
            Some(permit) => permit.attach(&db, &trace),
            None => Attempt::begin(&db, &trace, evidence),
        };
        if proof.is_none() {
            begin(evidence)?.finish("rejected")?;
            return Err(Error::Review("model_version_required"));
        }
        let binary = payload.binary();
        if (!dest.local && (mode != "protected" || binary)) || (binary && mode == "strict") {
            begin(evidence)?.finish("rejected")?;
            return Err(Error::Review(if binary {
                "unapproved_binary"
            } else {
                "local_only"
            }));
        }
        // The node that sent a call has checked it, and checks the answer. A marker that an earlier
        // check of the run left in the request says that its answer has to be read as well.
        let examined = T::TEXT
            && ctx.forwarded.is_none()
            && (policy::examines(&mode, dest.local)
                || payload
                    .texts()
                    .iter()
                    .any(|text| markers(text).next().is_some()));
        let mut vault = Vault::new(&trace)?;
        if let Some(permit) = &ctx.forwarded {
            if let Err(error) = permit.bind(dest, &trace.org, &evidence.version, &mut vault) {
                begin(evidence)?.finish("rejected")?;
                return Err(error);
            }
        }
        // Such a call sends a page and nothing else of the document.
        let reading = [READING, DocumentInferRequest::KIND].contains(&evidence.kind.as_str());
        // The sender of a forwarded call has recorded what it sends.
        let mut files = Attachments::default();
        let mut handed = match &ctx.forwarded {
            Some(_) => Vec::new(),
            None => {
                let mut parts = payload.material(ctx.lineage.texts);
                if reading {
                    parts.iter_mut().for_each(Part::as_page);
                }
                material::bind(&db, &trace, &ctx.lineage, parts)?
            }
        };
        if reading {
            inputs.retain(|document| !handed.iter().any(|page| page.is_page_of(document)));
        }
        if T::TEXT && ctx.forwarded.is_none() && !ctx.lineage.files.is_empty() {
            files = ctx.lineage.files.held(&payload.texts());
            handed.extend(material::attached(&db, &trace, &files)?);
        }
        let sourced = inputs.len();
        inputs.extend(handed.iter().map(|set| set.input.clone()));
        evidence.inputs.clone_from(&inputs);
        vault.accept(&dest.model, ctx.lineage.grants);
        vault.quote_from(&trace, ctx.lineage.excerpts);
        if examined {
            let mut found = Default::default();
            let inspection = inspect(
                &db,
                &trace,
                Some(&operation),
                "privacy.input",
                &inputs,
                |batch| {
                    batch.attach(files);
                    let result = payload.protect(batch, &mut vault);
                    found = std::mem::take(&mut batch.handed);
                    result
                },
            );
            inputs.truncate(sourced);
            inputs.extend(material::assess(&db, &trace, &handed, found, &inspection)?);
            evidence.inputs.clone_from(&inputs);
            let (_, categories) = match inspection {
                Ok(result) => result,
                Err(error) => {
                    begin(evidence)?.finish("rejected")?;
                    return Err(match error {
                        Error::Unavailable => Error::Review("classifier_unavailable"),
                        _ => error,
                    });
                }
            };
            if !categories.is_empty() || vault.has_markers() {
                evidence.personal = "yes".into();
            } else if !binary {
                evidence.personal = "no".into();
            }
        }
        let active = Invocation {
            examined,
            db: db.clone(),
            trace: trace.clone(),
            operation,
            inputs,
            actor: ctx.actor,
            revision,
            vault,
            forced_form: payload.forces_form(),
            remote: dest.remote_service.map(|service_id| forward::Target {
                node: dest.node.clone(),
                service_id,
                model: dest.model.clone(),
                version: evidence.version.clone(),
            }),
            attempt: begin(evidence)?,
        };
        if let Err(error) = active.authorize() {
            active.attempt.finish("rejected")?;
            return Err(error);
        }
        Ok((payload, Access(Some(active))))
    }
}

impl Invocation {
    fn authorize(&self) -> Result<()> {
        // Reads through connections of its own, so it cannot wait for the one taken below.
        if !self.vault.sources_open() {
            return Err(Error::Denied);
        }
        let conn = self.db.read().map_err(|_| Error::Unavailable)?;
        let member = self.trace.actor_user_id.as_deref();
        resolve_org(&conn, Some(&self.trace.org), member)?;
        if self.actor.kind().as_str() == "api_key" {
            let active: bool = conn.query_row(
                "SELECT EXISTS(SELECT 1 FROM api_keys WHERE uid=?1 AND is_active=1)",
                params![self.actor.id()],
                |r| r.get(0),
            )?;
            if !active {
                return Err(Error::Denied);
            }
        }
        if policy::current(&conn, &self.trace.org)?.1 != self.revision {
            return Err(Error::Denied);
        }
        Ok(())
    }
}

pub(crate) async fn prepare<T: Payload>(
    db: Option<&DbPool>,
    node: String,
    target: &ResolvedExecutionTarget,
    ctx: &ExecutionContext,
    payload: T,
) -> std::result::Result<(T, Access), ExecutorError> {
    // A flow has not yet selected a model. Each leaf checks the fully assembled request.
    if ctx
        .forwarded
        .as_ref()
        .is_some_and(|permit| !permit.targets(target))
    {
        return Err(ExecutorError::Protection("unbound_service"));
    }
    let Some(mut destination) = Binding::resolve(target, &node) else {
        return Ok((payload, Access(None)));
    };
    let kind = payload.operation();
    let loaded = loaded_model(target, kind).await;
    destination.loaded = loaded.clone();
    let order = Order {
        db: db
            .cloned()
            .ok_or(ExecutorError::Protection("evidence_unavailable"))?,
        ctx: ctx.clone(),
        destination,
        node,
    };
    let (payload, access) = tokio::task::spawn_blocking(move || order.open(payload))
        .await
        .map_err(|_| ExecutorError::Protection("classifier_unavailable"))?
        .map_err(deny)?;
    if loaded != loaded_model(target, kind).await {
        if let Some(active) = access.0 {
            active.attempt.finish("rejected").map_err(deny)?;
        }
        return Err(ExecutorError::Protection("model_changed"));
    }
    Ok((payload, access))
}

pub(crate) async fn prepare_external<T: Payload>(
    db: DbPool,
    ctx: ExecutionContext,
    service: String,
    model: String,
    payload: T,
) -> std::result::Result<(T, Access), ExecutorError> {
    tokio::task::spawn_blocking(move || {
        use crate::db::repository;
        let node = repository::get_setting(&db, repository::LOCAL_NODE_ID_SETTING)
            .map_err(|_| Error::Unavailable)?
            .ok_or(Error::Unavailable)?;
        Order {
            db,
            ctx,
            node: node.clone(),
            destination: Binding {
                service,
                remote_service: None,
                model,
                node,
                local: false,
                managed: false,
                loaded: None,
            },
        }
        .open(payload)
    })
    .await
    .map_err(|_| ExecutorError::Protection("classifier_unavailable"))?
    .map_err(deny)
}

/// A picture for a service that this node runs, given as its id and address. `version` is what
/// the caller made the service load. Without it the call needs the version that an administrator
/// bound to the service.
pub(crate) fn service_media(
    db: &DbPool,
    node: &str,
    ctx: ExecutionContext,
    kind: &'static str,
    (service, endpoint): (i64, &str),
    model: &str,
    version: Option<Version>,
) -> std::result::Result<Access, ExecutorError> {
    let order = Order {
        db: db.clone(),
        ctx,
        node: node.into(),
        destination: Binding {
            service: service.to_string(),
            remote_service: None,
            model: model.into(),
            node: node.into(),
            local: local_endpoint(endpoint),
            managed: false,
            loaded: version,
        },
    };
    order
        .open(ImageInput {
            kind,
            images: Vec::new(),
        })
        .map(|(_, access)| access)
        .map_err(deny)
}

/// Whether the policy lets any model take in pictures or sound, to say so before work starts that
/// is nothing without them. When Core cannot tell, it does not.
pub(crate) fn admits_media(db: &DbPool, org: &str) -> bool {
    db.read()
        .ok()
        .and_then(|conn| policy::current(&conn, org).ok())
        .is_some_and(|(mode, _)| mode != "strict")
}

/// Why no picture goes to a model.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PictureStop {
    /// No model of that name runs here and reads pictures.
    Unread,
    /// The version of the model is not known, so nobody could say what read the picture.
    Version,
    /// The policy lets no model read what Core cannot check.
    Policy,
}

/// Whether a picture for this target passes the rules of `Order::open`, to say so before a person
/// asks. It allows nothing: the call is checked for itself.
pub(crate) async fn admits_picture(
    db: &DbPool,
    node: &str,
    org: Option<&str>,
    user: &str,
    target: &ResolvedExecutionTarget,
) -> std::result::Result<(), PictureStop> {
    let mut destination = Binding::resolve(target, node).ok_or(PictureStop::Unread)?;
    destination.loaded = loaded_model(target, "chat").await;
    let known = db.read().map_err(|_| Error::Unavailable).and_then(|conn| {
        let org = resolve_org(&conn, org, Some(user))?;
        let (mode, _) = policy::current(&conn, &org)?;
        Ok((mode, destination.proof(&conn, &org)?))
    });
    // What cannot be read now stops the call as well.
    let (mode, proof) = known.map_err(|_| PictureStop::Policy)?;
    if !destination.local {
        return Err(PictureStop::Unread);
    }
    if mode == "strict" {
        return Err(PictureStop::Policy);
    }
    proof.map(|_| ()).ok_or(PictureStop::Version)
}

/// A picture or a sound for a model whose files Core itself chose on this node.
pub(crate) fn native_media(
    db: &DbPool,
    node: &str,
    ctx: &ExecutionContext,
    kind: &'static str,
    model: &str,
    version: &Version,
    media: Option<Part<'_>>,
) -> std::result::Result<Access, ExecutorError> {
    let order = Order {
        db: db.clone(),
        ctx: ctx.clone(),
        node: node.into(),
        destination: Binding {
            service: format!("embedded/{model}"),
            remote_service: None,
            model: model.into(),
            node: node.into(),
            local: true,
            managed: true,
            loaded: Some(version.clone()),
        },
    };
    order
        .open(ImageInput {
            kind,
            images: media.into_iter().map(Part::into_owned).collect(),
        })
        .map(|(_, access)| access)
        .map_err(deny)
}

impl Access {
    /// Whether what was allowed at the start still is, for work that goes on after the check.
    pub(crate) fn recheck(&self) -> std::result::Result<(), ExecutorError> {
        match &self.0 {
            Some(active) => active.authorize().map_err(deny),
            None => Ok(()),
        }
    }

    /// Ends work that ran out of Core's sight, with the sound it turned out to have been given.
    pub(crate) fn settle(
        self,
        status: &str,
        sound: Option<&Sound>,
    ) -> std::result::Result<(), ExecutorError> {
        let Some(active) = self.0 else {
            return Ok(());
        };
        let input = sound
            .map(|sound| sound.register(&active.db, &active.trace))
            .transpose()
            .map_err(deny)?;
        active
            .attempt
            .finish_with(status, input.as_slice())
            .map_err(deny)
    }

    pub(crate) fn complete(self, success: bool) -> std::result::Result<(), ExecutorError> {
        if let Some(invocation) = self.0 {
            invocation
                .attempt
                .finish(if success { "completed" } else { "failed" })
                .map_err(deny)?;
        }
        Ok(())
    }

    pub(super) fn finish<T>(
        self,
        result: std::result::Result<T, ExecutorError>,
    ) -> std::result::Result<T, ExecutorError> {
        self.complete(result.is_ok())?;
        result
    }
}
