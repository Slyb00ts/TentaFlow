// ============ File: forward.rs - Bind a protected model call to a single authenticated mesh hop. ============

use super::{deny, Access, Binding, ExecutionContext, ExecutorError, ResolvedExecutionTarget};
use crate::compliance::governance::{commit, jobs::resolve_org, Error, Result};
use crate::compliance::privacy::inspection::Vault;
use crate::db::{repository, DbPool};
use crate::error::CoreError;
use crate::flow_engine::{dispatcher::FlowActor, dispatchers_impl::protection_reason};
use chrono::Utc;
use rusqlite::{params, Transaction};
use std::sync::Arc;
use tentaflow_protocol::{
    cbor, AudioOperation, ErrorInfo, ErrorType, ForwardIdentity, ForwardedInference, ModelPayload,
    ModelRequest, ModelResponse, ModelResult, ModelStreamChunk, StreamChunkType,
};

const WINDOW_MS: i64 = 120_000;
/// As many fragments as a footnote can number.
const MAX_FRAGMENTS: u32 = 999_999;

/// The reasons a forwarded call can be refused for. Both ends look a code up here, so text
/// that is not one of these neither leaves this node nor is taken from another one.
const REASONS: &[&str] = &[
    "access_denied",
    "answer_unavailable",
    "binary_input",
    "classifier_unavailable",
    "evidence_conflict",
    "evidence_unavailable",
    "invalid_input",
    "invalid_or_expired_marker",
    "invalid_protocol_field",
    "local_only",
    "malformed_marker",
    "marker_conflict",
    "model_changed",
    "model_version_conflict",
    "model_version_required",
    "numeric_identifier",
    "schema_mismatch",
    "secret",
    "sensitive_context",
    "text_size_limit",
    "unapproved_binary",
    "unbound_service",
    "uncertain_identity_field",
    "unexpected_marker",
    "unknown_message_role",
    "unreadable_text",
    "unsafe_field",
    "unsupported_answer",
    "untrusted_image_reference",
];

/// A refusal whose reason is not on the list.
const UNSPECIFIED: &str = "unspecified_refusal";

fn listed(code: Option<&str>) -> &'static str {
    REASONS
        .iter()
        .copied()
        .find(|reason| Some(*reason) == code)
        .unwrap_or(UNSPECIFIED)
}

/// A refusal as the node that asked learns of it.
pub(crate) fn refused(reason: &str) -> ErrorInfo {
    let reason = listed(Some(reason));
    ErrorInfo {
        error_type: ErrorType::ContentFiltered,
        message: CoreError::DataProtection { reason }.to_string(),
        details: Some(reason.to_owned()),
    }
}

/// Why a call made for someone else failed. A refusal is told by its type and code, any other
/// failure by its message.
pub(crate) fn failure(context: &str, error: &anyhow::Error) -> ErrorInfo {
    match protection_reason(error) {
        Some(reason) => refused(reason),
        None => ErrorInfo {
            error_type: ErrorType::InternalError,
            message: format!("{context}: {error}"),
            details: None,
        },
    }
}

fn refusal(error: &ErrorInfo) -> Option<&'static str> {
    (error.error_type == ErrorType::ContentFiltered).then(|| listed(error.details.as_deref()))
}

/// A refusal by the node that was asked is a refusal here too, and not a broken node.
pub(in crate::services::runtime) fn answer(
    response: ModelResponse,
) -> std::result::Result<ModelResponse, ExecutorError> {
    let refused = match &response.result {
        ModelResult::Error(error) => refusal(error),
        _ => None,
    };
    match refused {
        Some(reason) => Err(ExecutorError::Protection(reason)),
        None => Ok(response),
    }
}

/// The same for one frame of a streamed answer.
pub(in crate::services::runtime) fn frame(
    chunk: ModelStreamChunk,
) -> std::result::Result<ModelStreamChunk, CoreError> {
    let refused = match &chunk.chunk {
        StreamChunkType::Error(error) => refusal(error),
        _ => None,
    };
    match refused {
        Some(reason) => Err(CoreError::DataProtection { reason }),
        None => Ok(chunk),
    }
}

#[derive(Clone)]
pub(crate) struct Permit(Arc<ForwardIdentity>);

impl std::fmt::Debug for Permit {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Permit")
            .field("source_attempt", &self.0.source_attempt)
            .finish_non_exhaustive()
    }
}

impl Permit {
    pub(super) fn correlate(&self, db: &DbPool, trace: &mut super::Trace) -> Result<()> {
        let origin = &self.0;
        trace.processor = Some(trace.node.clone());
        trace.node = origin.sender.clone();
        trace.conversation = origin.conversation.clone();
        trace.origin = origin.origin.clone();
        trace.actor_kind = origin.actor_kind.clone();
        trace.actor_id = origin.actor_id.clone();
        if trace.actor_user_id.is_none() {
            trace.name_party(&*db.read().map_err(|_| Error::Unavailable)?)?;
        }
        Ok(())
    }

    pub(super) fn attach(&self, db: &DbPool, trace: &super::Trace) -> Result<super::Attempt> {
        super::Attempt::receive(db, trace, &self.0.source_attempt)
    }

    pub(crate) fn targets(&self, target: &ResolvedExecutionTarget) -> bool {
        matches!(target, ResolvedExecutionTarget::Local { service_id, model_name, .. }
            if *service_id == self.0.service_id && model_name == &self.0.model)
    }

    pub(super) fn bind(
        &self,
        dest: &Binding,
        org: &str,
        version: &str,
        vault: &mut Vault,
    ) -> Result<()> {
        let permit = &self.0;
        if permit.destination != dest.node
            || permit.org != org
            || permit.service_id.to_string() != dest.service
            || permit.model != dest.model
            || permit.version != version
        {
            return Err(Error::Review("model_version_conflict"));
        }
        vault.accept_forwarded(&permit.markers, permit.fragments)
    }
}

pub(super) struct Target {
    pub node: String,
    pub service_id: i64,
    pub model: String,
    pub version: String,
}

impl Access {
    pub(in crate::services::runtime) fn forward(
        &self,
        request: ModelRequest,
    ) -> std::result::Result<Vec<u8>, ExecutorError> {
        let active = self
            .0
            .as_ref()
            .ok_or(ExecutorError::Protection("unbound_service"))?;
        let target = active
            .remote
            .as_ref()
            .ok_or(ExecutorError::Protection("unbound_service"))?;
        active.authorize().map_err(deny)?;
        let identity = ForwardIdentity {
            sender: active.trace.node.clone(),
            destination: target.node.clone(),
            service_id: target.service_id,
            model: target.model.clone(),
            version: target.version.clone(),
            source_task: active.trace.task_id.clone(),
            source_attempt: active.attempt.id().to_owned(),
            source_operation: active.operation.clone(),
            source_parent: active.trace.parent.clone(),
            source_run: active.trace.run_id.clone(),
            source_step: active.trace.step_id.clone(),
            conversation: active.trace.conversation.clone(),
            origin: active.trace.origin.clone(),
            actor_id: active.trace.actor_id.clone(),
            actor_kind: active.trace.actor_kind.clone(),
            org: active.trace.org.clone(),
            initiator: active.trace.actor_user_id.clone(),
            issued_at_ms: Utc::now().timestamp_millis(),
            markers: active.vault.issued_markers(),
            fragments: active.vault.fragments().min(MAX_FRAGMENTS as usize) as u32,
        };
        let envelope = ForwardedInference { identity, request };
        valid_request(&envelope, envelope.request.stream).map_err(deny)?;
        cbor::encode(&envelope).map_err(|_| ExecutorError::Protection("invalid_input"))
    }
}

fn valid_request(envelope: &ForwardedInference, streaming: bool) -> Result<()> {
    let identity = &envelope.identity;
    let request = &envelope.request;
    let model = match &request.payload {
        ModelPayload::Completion(value)
            if value.audio_input.is_none()
                && value.memory_options.is_none()
                && value.tts_options.is_none()
                && value.prefix_cache_id.is_none() =>
        {
            &value.model
        }
        ModelPayload::Embeddings(value) if !streaming => &value.model,
        ModelPayload::Rerank(value) if !streaming => &value.model,
        ModelPayload::Audio(value) if !streaming => match &value.operation {
            AudioOperation::TTS { model, .. } => model,
            _ => return Err(Error::Denied),
        },
        _ => return Err(Error::Denied),
    };
    if request.stream != streaming
        || request.session_id.is_some()
        || request.metadata.as_ref().is_some_and(|headers| {
            headers.iter().any(|(key, value)| {
                !matches!(
                    key.as_str(),
                    crate::services::runtime::context::MESH_HOP_HEADER
                        | crate::services::runtime::context::MESH_EXACT_MODEL_HEADER
                ) || value != "1"
            })
        })
        || model != &identity.model
        || model.is_empty()
        || model.len() > 1024
        || identity.version.is_empty()
        || identity.version.len() > 1024
        || identity.org.is_empty()
        || identity.org.len() > 512
        || identity
            .initiator
            .as_ref()
            .is_some_and(|id| id.is_empty() || id.len() > 512)
        || crate::flow_engine::dispatcher::FlowOrigin::parse(&identity.origin).is_none()
        || crate::auth::actor::ActorKind::parse(&identity.actor_kind).is_none()
        || identity.actor_id.is_empty()
        || identity.actor_id.len() > 512
        || identity.actor_id.contains(char::is_control)
        || (identity.actor_kind == "user" && identity.initiator.is_none())
        || identity.initiator.as_ref().is_some_and(|owner| {
            !matches!(identity.actor_kind.as_str(), "user" | "api_key")
                || owner != &identity.actor_id
        })
        || [
            &identity.source_parent,
            &identity.source_run,
            &identity.source_step,
        ]
        .into_iter()
        .flatten()
        .any(|id| id.is_empty() || id.len() > 512 || id.contains(char::is_control))
        || uuid::Uuid::parse_str(&identity.conversation).is_err()
        || uuid::Uuid::parse_str(&identity.source_operation).is_err()
        || uuid::Uuid::parse_str(&identity.source_attempt).is_err()
        || uuid::Uuid::parse_str(&identity.source_task).is_err()
        || uuid::Uuid::parse_str(&request.request_id).is_err()
        || identity.markers.len() > 16_384
        || identity
            .markers
            .iter()
            .any(|m| tentaflow_privacy::markers(m).next() != Some(m.as_str()))
        // Core labels fragments only in the run of a person who may read them.
        || identity.fragments > MAX_FRAGMENTS
        || (identity.fragments > 0 && identity.initiator.is_none())
    {
        return Err(Error::Denied);
    }
    Ok(())
}

fn claim(
    tx: &Transaction<'_>,
    identity: &ForwardIdentity,
    peer: &str,
    node: &str,
    now: i64,
) -> Result<()> {
    if peer.is_empty()
        || node.is_empty()
        || peer == node
        || peer != identity.sender
        || node != identity.destination
        || now.abs_diff(identity.issued_at_ms) > WINDOW_MS as u64
    {
        return Err(Error::Denied);
    }
    resolve_org(tx, Some(&identity.org), identity.initiator.as_deref())?;
    tx.execute(
        "DELETE FROM ml_forward_receipts WHERE expires_ms < ?1 AND status != 'running'",
        [now],
    )?;
    if tx.execute(
        "INSERT INTO ml_forward_receipts(sender_node,attempt_id,expires_ms,org_id,task_id,status)
        VALUES(?1,?2,?3,?4,?5,'received')
        ON CONFLICT(sender_node,attempt_id) DO NOTHING",
        params![
            peer,
            identity.source_attempt,
            identity.issued_at_ms.saturating_add(WINDOW_MS),
            identity.org,
            identity.source_task
        ],
    )? != 1
    {
        return Err(Error::Denied);
    }
    Ok(())
}

pub(crate) async fn receive(
    db: Option<&DbPool>,
    peer: String,
    bytes: Vec<u8>,
    streaming: bool,
) -> Result<(ModelRequest, ExecutionContext)> {
    let db = db.cloned().ok_or(Error::Unavailable)?;
    tokio::task::spawn_blocking(move || {
        let envelope: ForwardedInference = cbor::decode(&bytes).map_err(|_| Error::Denied)?;
        valid_request(&envelope, streaming)?;
        let ForwardedInference { identity, request } = envelope;
        let node = repository::get_setting(&db, repository::LOCAL_NODE_ID_SETTING)
            .map_err(|_| Error::Unavailable)?
            .ok_or(Error::Denied)?;
        commit(&db, |tx| {
            claim(tx, &identity, &peer, &node, Utc::now().timestamp_millis())
        })?;
        let mut ctx = ExecutionContext::mesh_reverse(request.metadata.as_deref());
        ctx.actor = FlowActor::system_component(format!("mesh/{peer}"));
        ctx.org_id = Some(identity.org.clone());
        ctx.exact_model = true;
        ctx.operation_id = identity.source_operation.clone();
        ctx.lineage.task_id = identity.source_task.clone();
        ctx.lineage.parent_task_id = identity.source_parent.clone();
        ctx.lineage.run_id = identity.source_run.clone();
        ctx.lineage.step_id = identity.source_step.clone();
        ctx.lineage.initiator = identity.initiator.clone().map(FlowActor::user);
        ctx.forwarded = Some(Permit(Arc::new(identity)));
        Ok((request, ctx))
    })
    .await
    .map_err(|_| Error::Unavailable)?
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::compliance::governance::{id, jobs::Trace};
    use tentaflow_protocol::{EmbeddingsPayload, RerankPayload};

    /// What the node that asked makes of `error` once it came over the wire.
    fn received(error: ErrorInfo) -> std::result::Result<ModelResponse, ExecutorError> {
        let sent = cbor::encode(&ModelResponse {
            request_id: id(),
            result: ModelResult::Error(error),
            metrics: None,
        });
        answer(cbor::decode(&sent.unwrap()).unwrap())
    }

    #[test]
    fn a_refusal_crosses_the_mesh_as_a_listed_code_and_never_as_text() {
        const TEXT: &str = "Jan Przykładowy, org-other";
        let refusal = |reason| {
            let error = anyhow::Error::new(CoreError::DataProtection { reason }).context(TEXT);
            failure(TEXT, &error)
        };
        let named = refusal("malformed_marker");
        assert!(!format!("{named:?}").contains(TEXT));
        assert!(matches!(
            received(named),
            Err(ExecutorError::Protection("malformed_marker"))
        ));

        // A code of some other part of this node says more than the caller may know.
        let unlisted = refusal("tenant_mismatch");
        assert!(!format!("{unlisted:?}").contains("tenant_mismatch"));
        let foreign = |details: Option<&str>| ErrorInfo {
            error_type: ErrorType::ContentFiltered,
            message: format!("data_protection.malformed_marker {TEXT}"),
            details: details.map(str::to_owned),
        };
        for error in [
            unlisted,
            foreign(None),
            foreign(Some(TEXT)),
            foreign(Some("malformed_marker ")),
        ] {
            assert!(matches!(
                received(error),
                Err(ExecutorError::Protection(UNSPECIFIED))
            ));
        }

        // A message that only looks like a refusal is an ordinary failure.
        let mut plain = foreign(Some("malformed_marker"));
        plain.error_type = ErrorType::InternalError;
        assert!(received(plain).is_ok());
    }

    #[tokio::test]
    async fn protected_envelope_is_single_use_and_bound_to_both_peers_and_model() {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        crate::db::migrations::run(&conn).unwrap();
        let db = Arc::new(crate::db::Db::from_connection(conn));
        repository::set_setting(&db, repository::LOCAL_NODE_ID_SETTING, "node-b").unwrap();
        let token = "[[TF_OSOBA_0123456789abcdef01234567]]";
        let mut envelope = ForwardedInference {
            identity: ForwardIdentity {
                sender: "node-a".into(),
                destination: "node-b".into(),
                org: "org-default".into(),
                service_id: 17,
                model: "test-ranker".into(),
                version: "exact-weights".into(),
                source_task: id(),
                source_attempt: id(),
                source_operation: id(),
                source_parent: None,
                source_run: Some(id()),
                source_step: Some("rank".into()),
                origin: "chat".into(),
                conversation: id(),
                actor_kind: "system".into(),
                actor_id: "system/test".into(),
                initiator: None,
                issued_at_ms: Utc::now().timestamp_millis(),
                markers: vec![token.to_owned()],
                fragments: 0,
            },
            request: ModelRequest {
                request_id: id(),
                payload: ModelPayload::Embeddings(EmbeddingsPayload {
                    model: "test-ranker".into(),
                    input: vec![token.into()],
                    normalize: true,
                }),
                stream: false,
                metadata: None,
                session_id: None,
            },
        };
        let send = |peer: &str, value: &ForwardedInference| {
            receive(
                Some(&db),
                peer.to_owned(),
                cbor::encode(value).unwrap(),
                false,
            )
        };
        let now = envelope.identity.issued_at_ms;
        assert!(send("unrelated", &envelope).await.is_err());
        envelope.identity.issued_at_ms -= WINDOW_MS + 1;
        assert!(send("node-a", &envelope).await.is_err());
        envelope.identity.issued_at_ms = now;
        envelope.identity.destination = "node-c".into();
        assert!(send("node-a", &envelope).await.is_err());
        envelope.identity.destination = "node-b".into();
        envelope.identity.markers.push("not-a-marker".into());
        assert!(send("node-a", &envelope).await.is_err());
        envelope.identity.markers.pop();
        // Nobody asked for whom a source could have been read.
        envelope.identity.fragments = 1;
        assert!(send("node-a", &envelope).await.is_err());
        envelope.identity.fragments = 0;
        envelope.request.payload = ModelPayload::Rerank(RerankPayload {
            model: "other".into(),
            query: token.into(),
            documents: vec!["a".into()],
            top_n: None,
            return_documents: false,
        });
        assert!(send("node-a", &envelope).await.is_err());
        envelope.identity.model = "other".into();
        let (_, ctx) = send("node-a", &envelope).await.unwrap();
        assert!(send("node-a", &envelope).await.is_err());
        assert!(ctx.exact_model && ctx.user.is_none() && ctx.next_hop().is_err());
        assert_eq!(ctx.lineage.task_id, envelope.identity.source_task);
        assert_eq!(ctx.operation_id, envelope.identity.source_operation);
        let mut trace = Trace::resolve(
            &db,
            "node-b",
            ctx.org_id.as_deref(),
            &ctx.actor,
            ctx.origin,
            &ctx.lineage,
        )
        .unwrap();
        let permit = ctx.forwarded.unwrap();
        permit.correlate(&db, &mut trace).unwrap();
        let receipt = permit.attach(&db, &trace).unwrap();
        assert_eq!(receipt.id(), envelope.identity.source_attempt);
        assert!(permit.attach(&db, &trace).is_err());
        receipt.finish("completed").unwrap();
        let db_count: i64 = db
            .read()
            .unwrap()
            .query_row("SELECT COUNT(*) FROM ml_job_attempts", [], |r| r.get(0))
            .unwrap();
        assert_eq!(db_count, 0);
        let mut vault = Vault::new(&trace).unwrap();
        let mut dest = Binding {
            service: "17".into(),
            node: "node-b".into(),
            model: "other".into(),
            remote_service: None,
            managed: false,
            local: true,
            loaded: None,
        };
        assert!(permit
            .bind(&dest, "org-default", "wrong-weights", &mut vault)
            .is_err());
        permit
            .bind(&dest, "org-default", "exact-weights", &mut vault)
            .unwrap();
        assert_eq!(vault.restore(token).unwrap(), token);
        // A well-formed marker that this operation never received stays hidden here too.
        assert_eq!(
            vault.restore(&token.replace("0123", "3210")).unwrap(),
            tentaflow_privacy::MASK
        );
        // The person a call is for may be shown the footnotes of what was read for them.
        envelope.identity.actor_kind = "user".into();
        envelope.identity.actor_id = "reader".into();
        envelope.identity.initiator = Some("reader".into());
        envelope.identity.fragments = 2;
        assert!(valid_request(&envelope, false).is_ok());
        let asked = Permit(Arc::new(envelope.identity.clone()));
        let mut labelled = Vault::new(&trace).unwrap();
        asked
            .bind(&dest, "org-default", "exact-weights", &mut labelled)
            .unwrap();
        assert_eq!((vault.fragments(), labelled.fragments()), (0, 2));
        dest.service = "18".into();
        assert!(permit
            .bind(&dest, "org-default", "exact-weights", &mut vault)
            .is_err());
    }
}
