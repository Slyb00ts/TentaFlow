// =============================================================================
// Plik: compliance/ai_gateway.rs
// Opis: Centralna brama AI audit zapisująca prompty, odpowiedzi i tool calls.
// Przykład: AiGateway::start_chat_event(&request, user, context)?;
// =============================================================================

use anyhow::{anyhow, Context, Result};
use rusqlite::{params, Connection, OptionalExtension};

use crate::api::openai::types::{
    ChatCompletionRequest, ChatCompletionResponse, ContentPart, MessageContent, ToolCall, Usage,
};
use crate::auth::acl::UserContext;
use crate::db::DbPool;

use super::audit_worker;
use super::models::{
    AiEventStatus, AiPayloadKind, ComplianceRiskClass, NewAiEvent, NewAiPayload, NewAiToolCall,
    ToolCallStatus,
};
use super::repository::{
    add_ai_payload, add_ai_tool_call, default_ai_legal_basis_id, finish_ai_event, start_ai_event,
};

/// Procesowy przelacznik egzekwowania limitow tokenow, ustawiany raz na
/// starcie z `config.token_metrics.enabled`. Dzieki temu liczne miejsca
/// tworzace `AiGateway` (routing, flow, agenci) nie musza przenosic calego
/// NodeConfig - odczytuja flage jednym wywolaniem.
static TOKEN_QUOTA_ENABLED: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(true);

/// Ustawia procesowy stan egzekwowania limitow tokenow (startup).
pub fn set_token_quota_enabled(enabled: bool) {
    TOKEN_QUOTA_ENABLED.store(enabled, std::sync::atomic::Ordering::Relaxed);
}

/// Czy egzekwowac limity tokenow i zliczac zuzycie (domyslnie true).
pub fn token_quota_enabled() -> bool {
    TOKEN_QUOTA_ENABLED.load(std::sync::atomic::Ordering::Relaxed)
}

#[derive(Debug, Clone, Default)]
pub struct AiGatewayContext {
    /// The flow run this call is made on behalf of (an addon block running inside
    /// a flow). Its content belongs to that run: the router opens no top-level
    /// run for it and records it as a child step of the parent, or not at all.
    pub parent_run: Option<crate::flow_engine::dispatchers::ParentRun>,
    pub org_id: Option<String>,
    pub addon_id: Option<String>,
    pub instance_id: Option<String>,
    pub flow_id: Option<String>,
    pub flow_node_id: Option<String>,
    /// Agent definition driving this call (Harness §3.1). Set by the
    /// gateway-aware LlmDispatcherImpl from flow variables the harness writes.
    pub agent_id: Option<String>,
    /// Agent run this call belongs to - the correlation key that stitches every
    /// `compliance_ai_events` row of one harness run together (§3.4).
    pub agent_run_id: Option<String>,
    /// Cross-event correlation key for a single user turn (§3.4). The routing
    /// layer seeds it with the session event's `request_id`; the flow's per-call
    /// `llm` events copy that value here so all rows of one turn share it. When
    /// `None`, a started event becomes its own anchor (its `request_id`).
    pub correlation_id: Option<String>,
    /// A narrow, allowlisted channel carrying call options from an addon
    /// (host fn `llm_generate`) into the flow's `envelope.meta`. Routing copies
    /// these pairs into `initial.meta`, and the `vector` node reads the
    /// collection filter (`collection_id`) and retrieval size (`top_k`) from
    /// them. Filled ONLY by `llm_generate` from its key allowlist - arbitrary
    /// options never pass. Empty for /v1 users, cameras and agents. Not audit
    /// data (never written to `compliance_ai_events`), only flow plumbing that
    /// travels the path addon_id/org_id already take.
    pub flow_meta: std::collections::BTreeMap<String, serde_json::Value>,
    /// The way back for `flow_meta`: the streaming router leaves the citations
    /// of the flow run that answered here before the stream ends. Only the
    /// addon `llm` stream host function sets it, for a stream bound to a
    /// panel; not audit data either.
    pub flow_citations: Option<crate::routing::FlowCitations>,
    /// Called for every step of the flow run that settles, so a stream still
    /// waiting for its first token is known to be alive. Set like
    /// `flow_citations`, only by the addon `llm` stream host function.
    pub flow_steps: Option<crate::routing::FlowSteps>,
}

const PRIVATE_CONTENT: &str = "[private document]";

#[derive(Debug, Clone)]
pub struct AiGateway {
    db: DbPool,
    node_id: String,
    /// Czy egzekwowac limity tokenow i zliczac zuzycie (config.token_metrics.enabled).
    quota_enabled: bool,
    /// When set, a quota that cannot be read refuses the call instead of letting
    /// it through. Only callers that must not run on an unknown quota (BPMN
    /// process steps) turn it on; chat and flows stay fail-open.
    strict_quota_reads: bool,
    private_documents: bool,
}

/// The token quota could not be read, so nobody can tell whether it is spent.
/// Distinct from [`crate::error::CoreError::RateLimitExceeded`], which means the
/// quota IS spent.
#[derive(Debug, thiserror::Error)]
#[error("token quota unreadable: {0}")]
pub struct QuotaReadError(String);

enum QuotaFailure {
    Exceeded(anyhow::Error),
    Unreadable(QuotaReadError),
}

#[derive(Debug, Clone)]
pub struct AiEventHandle {
    db: DbPool,
    event_id: String,
    /// The minted `request_id` of this event. Routing uses the session event's
    /// value as the turn's correlation key so the flow's per-call events copy it
    /// (§3.4).
    request_id: String,
    /// Tozsamosc wymagana do zliczania zuzycia tokenow na finiszu.
    node_id: String,
    org_id: String,
    /// Sentinel `__system__` gdy brak UserContext.
    user_id: String,
    model_id: String,
    /// Czy zliczac zuzycie tokenow przy finiszu (lustro AiGateway.quota_enabled).
    quota_enabled: bool,
    private_documents: bool,
    run: Option<std::sync::Arc<crate::flow_engine::node_adapter::RunSettle>>,
}

/// One EXECUTED tool call (HARNESS_PLAN §3.1) - the real outcome of running
/// a tool, as opposed to the model's request rows written at finish. Payloads
/// are hashed by the repository; only hashes reach the table.
#[derive(Debug, Clone)]
pub struct ToolExecution<'a> {
    /// Model-issued call id (`LlmToolCall.id`).
    pub tool_call_id: &'a str,
    /// Owning addon; `None` for core built-in tools.
    pub addon_id: Option<&'a str>,
    /// Public tool name (`"addon_id.tool_name"`).
    pub tool_name: &'a str,
    /// Arguments JSON as handed to the tool.
    pub arguments: &'a str,
    /// Tool output JSON (or error payload returned to the model).
    pub output: &'a str,
    pub success: bool,
    pub error_message: Option<&'a str>,
    /// Execution start; the finish instant is the recording time.
    pub started_at: chrono::DateTime<chrono::Utc>,
}

impl AiGateway {
    pub fn new(db: DbPool, node_id: impl Into<String>, quota_enabled: bool) -> Self {
        Self {
            db,
            node_id: node_id.into(),
            quota_enabled,
            strict_quota_reads: false,
            private_documents: false,
        }
    }

    /// A protected document is readable under a revocable grant. The
    /// operator's audit still receives attribution, status and usage.
    pub(crate) fn with_private_documents(mut self) -> Self {
        self.private_documents = true;
        self
    }

    /// Makes an unreadable quota refuse the call (see `strict_quota_reads`).
    pub fn with_strict_quota_reads(mut self) -> Self {
        self.strict_quota_reads = true;
        self
    }

    /// Applies the active token quotas to a call that has not been made yet,
    /// without opening an event. `Err` is either the spent-quota refusal
    /// (`CoreError::RateLimitExceeded`) or an infrastructure failure: a
    /// [`QuotaReadError`] when the quota could not be read, or a poisoned DB lock
    /// / unresolvable organization. Callers must treat anything other than
    /// `RateLimitExceeded` as "quota unknown" and decide what that means.
    pub fn check_token_quota(
        &self,
        model_id: &str,
        user: Option<&UserContext>,
        context: Option<&AiGatewayContext>,
    ) -> Result<()> {
        let org_id = {
            let conn = self.db.read().map_err(|_| anyhow!("blokada DB zatruta"))?;
            resolve_org_id(&conn, user, context)?
        };
        let user_id = user
            .map(|u| u.user_id.to_string())
            .unwrap_or_else(|| crate::db::repository::TOKEN_USAGE_SYSTEM_USER.to_string());
        self.read_token_quota(&org_id, &user_id, model_id)
            .map_err(|failure| match failure {
                QuotaFailure::Exceeded(error) => error,
                QuotaFailure::Unreadable(error) => anyhow::Error::new(error),
            })
    }

    pub fn start_chat_event(
        &self,
        request: &ChatCompletionRequest,
        user: Option<&UserContext>,
        context: Option<&AiGatewayContext>,
    ) -> Result<AiEventHandle> {
        self.start_event(
            "chat",
            &request.model,
            if self.private_documents {
                PRIVATE_CONTENT.to_owned()
            } else {
                chat_request_prompt_text(request)
            },
            user,
            context,
        )
    }

    /// The embeddings counterpart of [`start_chat_event`]: the same quota rule,
    /// the same audit row (backend `embeddings`). The prompt payload is a
    /// summary, never the texts: embedded documents can be large and are
    /// personal data, and a marker says all a reviewer can act on (like the
    /// audio marker of a chat prompt).
    pub fn start_embeddings_event(
        &self,
        model: &str,
        inputs: &[String],
        user: Option<&UserContext>,
        context: Option<&AiGatewayContext>,
    ) -> Result<AiEventHandle> {
        let chars: usize = inputs.iter().map(|text| text.chars().count()).sum();
        let summary = format!("[embeddings: {} inputs, {chars} chars]", inputs.len());
        self.start_event("embeddings", model, summary, user, context)
    }

    fn start_event(
        &self,
        backend: &'static str,
        model: &str,
        prompt_text: String,
        user: Option<&UserContext>,
        context: Option<&AiGatewayContext>,
    ) -> Result<AiEventHandle> {
        // Tozsamosc wyliczamy poza write-lockiem: helper egzekwujacy limity oraz
        // bump zuzycia wolaja repository fns biorace ten sam writer mutex (acquire),
        // ktory nie jest reentrantny - trzymanie go tutaj zakleszczyloby proces.
        let org_id = {
            let conn = self.db.read().map_err(|_| anyhow!("blokada DB zatruta"))?;
            resolve_org_id(&conn, user, context)?
        };
        let user_id_owned = user
            .map(|u| u.user_id.to_string())
            .unwrap_or_else(|| crate::db::repository::TOKEN_USAGE_SYSTEM_USER.to_string());
        let model_id_owned = model.to_string();

        self.enforce_token_quota(&org_id, &user_id_owned, &model_id_owned)?;

        // Mint the ids in-memory so the handle is usable immediately even when
        // the write is deferred to the async audit worker. A session/root event
        // with no inbound correlation key anchors the turn on its own request_id
        // (§3.4).
        let event_id = uuid::Uuid::new_v4().to_string();
        let request_id = uuid::Uuid::new_v4().to_string();
        let correlation_id = context
            .and_then(|c| c.correlation_id.clone())
            .unwrap_or_else(|| request_id.clone());
        let legal_basis_id = default_ai_legal_basis_id(&org_id);

        // Owned captures for the write (inline in sync mode, worker in async).
        let db = self.db.clone();
        let w_event_id = event_id.clone();
        let w_request_id = request_id.clone();
        let w_org_id = org_id.clone();
        let w_node_id = self.node_id.clone();
        let w_user_id = user.map(|u| u.user_id.to_string());
        let w_addon = context.and_then(|c| c.addon_id.clone());
        let w_instance = context.and_then(|c| c.instance_id.clone());
        let w_flow = context.and_then(|c| c.flow_id.clone());
        let w_flow_node = context.and_then(|c| c.flow_node_id.clone());
        let w_agent = context.and_then(|c| c.agent_id.clone());
        let w_agent_run = context.and_then(|c| c.agent_run_id.clone());
        let w_model = model.to_string();
        let private_documents = self.private_documents;
        dispatch_write(move || {
            let conn = db.write().map_err(|_| anyhow!("blokada DB zatruta"))?;
            start_ai_event(
                &conn,
                &w_event_id,
                &NewAiEvent {
                    org_id: &w_org_id,
                    user_id: w_user_id.as_deref(),
                    node_id: &w_node_id,
                    addon_id: w_addon.as_deref(),
                    instance_id: w_instance.as_deref(),
                    flow_id: w_flow.as_deref(),
                    flow_node_id: w_flow_node.as_deref(),
                    agent_id: w_agent.as_deref(),
                    agent_run_id: w_agent_run.as_deref(),
                    request_id: &w_request_id,
                    correlation_id: Some(&correlation_id),
                    model_id: &w_model,
                    backend,
                    risk_class: ComplianceRiskClass::High,
                    legal_basis_id: Some(&legal_basis_id),
                },
            )?;
            add_ai_payload(
                &conn,
                &NewAiPayload {
                    event_id: &w_event_id,
                    payload_kind: AiPayloadKind::Prompt,
                    content_text: &prompt_text,
                    content_redacted: private_documents,
                    token_count: None,
                },
            )?;
            Ok(())
        })?;

        Ok(AiEventHandle {
            db: self.db.clone(),
            event_id,
            request_id,
            node_id: self.node_id.clone(),
            org_id,
            user_id: user_id_owned,
            model_id: model_id_owned,
            quota_enabled: self.quota_enabled,
            private_documents,
            run: None,
        })
    }

    /// Egzekwuje aktywne limity tokenow przed startem wywolania. Domyslnie
    /// fail-open na bledach infrastruktury (DB) - tylko realne przekroczenie
    /// limitu blokuje request; z `strict_quota_reads` nieczytelny limit tez
    /// odmawia. Wszystkie odczyty repozytorium biora wlasny krotki lock, wiec
    /// helper NIE moze byc wolany z trzymanym write-lockiem.
    fn enforce_token_quota(&self, org_id: &str, user_id: &str, model_id: &str) -> Result<()> {
        match self.read_token_quota(org_id, user_id, model_id) {
            Ok(()) => Ok(()),
            Err(QuotaFailure::Exceeded(error)) => Err(error),
            Err(QuotaFailure::Unreadable(error)) if self.strict_quota_reads => {
                Err(anyhow::Error::new(error))
            }
            Err(QuotaFailure::Unreadable(error)) => {
                tracing::warn!(error = %error, "odczyt limitow tokenow nieudany - przepuszczam request");
                Ok(())
            }
        }
    }

    fn read_token_quota(
        &self,
        org_id: &str,
        user_id: &str,
        model_id: &str,
    ) -> std::result::Result<(), QuotaFailure> {
        fn unreadable(what: &str, error: anyhow::Error) -> QuotaFailure {
            QuotaFailure::Unreadable(QuotaReadError(format!("{what}: {error:#}")))
        }
        if !self.quota_enabled {
            return Ok(());
        }
        let quotas = match crate::db::repository::applicable_token_quotas(
            &self.db, org_id, user_id, model_id,
        ) {
            Ok(quotas) => quotas,
            Err(err) => return Err(unreadable("applicable quotas", err)),
        };
        if quotas.is_empty() {
            return Ok(());
        }

        let now = chrono::Utc::now();
        let day_key = now.format("%Y-%m-%d").to_string();
        let month_key = now.format("%Y-%m").to_string();

        for quota in &quotas {
            let period_key = if quota.period == "monthly" {
                &month_key
            } else {
                &day_key
            };

            // Swieza dzierzawa: limituj wzgledem przydzialu tego wezla; nieaktualna
            // lub jej brak → spadamy na globalny licznik zuzycia.
            let lease = match crate::db::repository::get_token_lease(
                &self.db,
                org_id,
                &quota.id,
                &self.node_id,
                period_key,
            ) {
                Ok(lease) => lease,
                Err(err) => return Err(unreadable("token lease", err)),
            };

            if let Some(lease) = lease {
                let fresh = chrono::DateTime::parse_from_rfc3339(&lease.expires_at)
                    .map(|exp| exp.with_timezone(&chrono::Utc) > now)
                    .unwrap_or(false);
                if fresh {
                    let used = match crate::db::repository::node_usage_for_quota(
                        &self.db,
                        &self.node_id,
                        quota,
                        period_key,
                    ) {
                        Ok(used) => used,
                        Err(err) => return Err(unreadable("node usage", err)),
                    };
                    if used >= lease.base_used + lease.granted_tokens {
                        return Err(QuotaFailure::Exceeded(quota_exceeded(quota)));
                    }
                    continue;
                }
            }

            let used =
                match crate::db::repository::global_usage_for_quota(&self.db, quota, period_key) {
                    Ok(used) => used,
                    Err(err) => return Err(unreadable("global usage", err)),
                };
            if used >= quota.max_total_tokens {
                return Err(QuotaFailure::Exceeded(quota_exceeded(quota)));
            }
        }
        Ok(())
    }

    /// Records one EXECUTED tool call against the latest `compliance_ai_events`
    /// row of an agent run (the LLM call that requested it - same
    /// `agent_run_id`). The tool_exec block calls this after running each tool;
    /// it pairs the model-issued call id with the real execution status, output
    /// hash and timing (§3.10). Returns `Ok(None)` when the run has no event yet
    /// (audit then no-ops - never blocks the tool loop).
    pub fn record_run_tool_execution(
        db: &DbPool,
        agent_run_id: &str,
        execution: &ToolExecution<'_>,
    ) -> Result<Option<String>> {
        let conn = db.write().map_err(|_| anyhow!("blokada DB zatruta"))?;
        let Some(event_id) = super::repository::latest_ai_event_id_for_run(&conn, agent_run_id)?
        else {
            return Ok(None);
        };
        let started_at = execution
            .started_at
            .format("%Y-%m-%dT%H:%M:%SZ")
            .to_string();
        let tool_call_id = add_ai_tool_call(
            &conn,
            &NewAiToolCall {
                event_id: &event_id,
                llm_tool_call_id: Some(execution.tool_call_id),
                addon_id: execution.addon_id,
                tool_name: execution.tool_name,
                input_text: execution.arguments,
                output_text: execution.output,
                status: if execution.success {
                    ToolCallStatus::Success
                } else {
                    ToolCallStatus::Failed
                },
                error_message: execution.error_message,
                started_at: Some(&started_at),
            },
        )?;
        Ok(Some(tool_call_id))
    }
}

impl AiEventHandle {
    /// An agent can start a turn before it knows which sources it needs.
    pub(crate) fn bind_run(
        &mut self,
        run: &std::sync::Arc<crate::flow_engine::node_adapter::RunSettle>,
    ) {
        self.run = Some(run.clone());
    }

    fn private_payload(&self) -> bool {
        self.private_documents
            || self
                .run
                .as_ref()
                .is_some_and(|run| run.has_private_documents())
    }

    pub fn event_id(&self) -> &str {
        &self.event_id
    }

    /// This event's `request_id`. Routing seeds the turn's `correlation_id` with
    /// the session event's value (§3.4).
    pub fn request_id(&self) -> &str {
        &self.request_id
    }

    /// Records the result of one executed tool call into
    /// `compliance_ai_tool_calls`. Called by the tool loop right after the
    /// tool returns - pairs the model-issued call id with the real status,
    /// output hash and timing. Returns the row's UUID `tool_call_id`.
    pub fn record_tool_execution(&self, execution: &ToolExecution<'_>) -> Result<String> {
        let conn = self.db.write().map_err(|_| anyhow!("DB lock poisoned"))?;
        let started_at = execution
            .started_at
            .format("%Y-%m-%dT%H:%M:%SZ")
            .to_string();
        add_ai_tool_call(
            &conn,
            &NewAiToolCall {
                event_id: &self.event_id,
                llm_tool_call_id: Some(execution.tool_call_id),
                addon_id: execution.addon_id,
                tool_name: execution.tool_name,
                input_text: execution.arguments,
                output_text: execution.output,
                status: if execution.success {
                    ToolCallStatus::Success
                } else {
                    ToolCallStatus::Failed
                },
                error_message: execution.error_message.map(|message| {
                    if self.private_payload() {
                        PRIVATE_CONTENT
                    } else {
                        message
                    }
                }),
                started_at: Some(&started_at),
            },
        )
    }

    pub fn finish_success(&self, response: &ChatCompletionResponse) -> Result<()> {
        let response_text = chat_response_text(response);
        let usage = response.usage.clone();
        let tool_calls: Vec<ToolCall> =
            response_tool_calls(response).into_iter().cloned().collect();
        self.finish_stream_success(&response_text, usage.as_ref(), &tool_calls)
    }

    pub fn finish_failed(&self, error_message: &str) -> Result<()> {
        let db = self.db.clone();
        let event_id = self.event_id.clone();
        let error_message = if self.private_payload() {
            PRIVATE_CONTENT.to_owned()
        } else {
            error_message.to_owned()
        };
        dispatch_write(move || {
            let conn = db.write().map_err(|_| anyhow!("blokada DB zatruta"))?;
            let audit_log_id =
                insert_ai_audit_row(&conn, &event_id, "error", Some(&error_message))?;
            finish_ai_event(
                &conn,
                &event_id,
                AiEventStatus::Failed,
                Some(audit_log_id),
                Some(&error_message),
            )
        })
    }

    pub fn finish_stream_success(
        &self,
        response_text: &str,
        usage: Option<&Usage>,
        tool_calls: &[ToolCall],
    ) -> Result<()> {
        self.finish_success_booking(
            response_text,
            usage.cloned().map(UsageBooking::Chat),
            tool_calls,
        )
    }

    /// Closes an embeddings event. The tokens go to the embedding counter, which
    /// quotas do not add to `total_tokens`; booking them as chat usage would
    /// charge a vector lookup like a completion.
    pub fn finish_embeddings_success(&self, summary: &str, embedding_tokens: i64) -> Result<()> {
        self.finish_success_booking(
            summary,
            Some(UsageBooking::Embedding(embedding_tokens)),
            &[],
        )
    }

    fn finish_success_booking(
        &self,
        response_text: &str,
        usage: Option<UsageBooking>,
        tool_calls: &[ToolCall],
    ) -> Result<()> {
        let db = self.db.clone();
        let event_id = self.event_id.clone();
        let node_id = self.node_id.clone();
        let org_id = self.org_id.clone();
        let user_id = self.user_id.clone();
        let model_id = self.model_id.clone();
        let quota_enabled = self.quota_enabled;
        let private_documents = self.private_payload();
        let response_text = if private_documents {
            PRIVATE_CONTENT.to_owned()
        } else {
            response_text.to_owned()
        };
        let tool_calls = tool_calls.to_vec();
        dispatch_write(move || {
            // Token accounting only touches the in-memory usage cache (no DB
            // lock), so ordering against `conn` below does not matter.
            bump_token_usage_for(
                quota_enabled,
                &node_id,
                &org_id,
                &user_id,
                &model_id,
                usage.as_ref(),
            );
            let conn = db.write().map_err(|_| anyhow!("blokada DB zatruta"))?;
            add_ai_payload(
                &conn,
                &NewAiPayload {
                    event_id: &event_id,
                    payload_kind: AiPayloadKind::Response,
                    content_text: &response_text,
                    content_redacted: private_documents,
                    token_count: usage.as_ref().and_then(UsageBooking::response_tokens),
                },
            )?;
            for call in &tool_calls {
                add_ai_tool_call(
                    &conn,
                    &NewAiToolCall {
                        event_id: &event_id,
                        llm_tool_call_id: Some(&call.id),
                        addon_id: None,
                        tool_name: &call.function.name,
                        input_text: &call.function.arguments,
                        output_text: "",
                        // Request-only row: the model REQUESTED this call; the
                        // execution outcome is recorded separately via
                        // `record_tool_execution`, never assumed Success here.
                        status: ToolCallStatus::Running,
                        error_message: None,
                        started_at: None,
                    },
                )?;
            }
            let audit_log_id = insert_ai_audit_row(&conn, &event_id, "success", None)?;
            finish_ai_event(
                &conn,
                &event_id,
                AiEventStatus::Success,
                Some(audit_log_id),
                None,
            )
        })
    }
}

fn quota_exceeded(quota: &crate::db::models::TokenQuota) -> anyhow::Error {
    anyhow!(crate::error::CoreError::RateLimitExceeded {
        message: format!(
            "token quota exceeded (scope={}, period={})",
            quota.scope_type, quota.period
        ),
    })
}

fn resolve_org_id(
    conn: &Connection,
    user: Option<&UserContext>,
    context: Option<&AiGatewayContext>,
) -> Result<String> {
    if let Some(org_id) = context.and_then(|c| c.org_id.as_deref()) {
        return Ok(org_id.to_string());
    }
    if let Some(user) = user {
        let user_id = user.user_id.to_string();
        let org_id = conn
            .query_row(
                "SELECT org_id FROM org_memberships WHERE user_id = ?1 ORDER BY granted_at ASC, org_id ASC LIMIT 1",
                params![user_id],
                |row| row.get::<_, String>(0),
            )
            .optional()
            .context("odczyt organizacji użytkownika dla AI audit")?;
        if let Some(org_id) = org_id {
            return Ok(org_id);
        }
    }
    Ok(crate::services::org::DEFAULT_ORG_ID.to_string())
}

fn chat_request_prompt_text(request: &ChatCompletionRequest) -> String {
    let mut lines = Vec::with_capacity(request.messages.len());
    for message in &request.messages {
        let content = message
            .content
            .as_ref()
            .map(message_content_text)
            .unwrap_or_default();
        lines.push(format!("{}: {}", message.role, content));
    }
    lines.join("\n")
}

fn message_content_text(content: &MessageContent) -> String {
    match content {
        MessageContent::Text(text) => text.clone(),
        MessageContent::Parts(parts) => parts
            .iter()
            .map(|part| match part {
                ContentPart::Text { text } => text.clone(),
                ContentPart::ImageUrl { image_url } => {
                    format!("[image_url:{}]", image_url.url)
                }
                // Audit keeps a MARKER, never the payload: a base64 waveform in
                // the compliance log is megabytes of noise and, unlike a URL,
                // says nothing a reviewer can act on.
                ContentPart::InputAudio { input_audio } => {
                    format!(
                        "[input_audio:{} {}B]",
                        input_audio.format,
                        input_audio.data.len()
                    )
                }
            })
            .collect::<Vec<_>>()
            .join("\n"),
    }
}

fn chat_response_text(response: &ChatCompletionResponse) -> String {
    response
        .choices
        .iter()
        .filter_map(|choice| choice.message.content.as_ref())
        .map(message_content_text)
        .collect::<Vec<_>>()
        .join("\n")
}

fn response_tool_calls(response: &ChatCompletionResponse) -> Vec<&ToolCall> {
    response
        .choices
        .iter()
        .filter_map(|choice| choice.message.tool_calls.as_ref())
        .flat_map(|calls| calls.iter())
        .collect()
}

/// Runs an audit write either inline (sync mode - the error propagates to the
/// caller, preserving the "prompt persisted before dispatch" guarantee) or on
/// the async worker (default - the error is logged, never blocks the request).
fn dispatch_write(work: impl FnOnce() -> Result<()> + Send + 'static) -> Result<()> {
    if audit_worker::audit_async_enabled() {
        audit_worker::submit(Box::new(move || {
            if let Err(e) = work() {
                tracing::warn!(error = %e, "async AI audit write failed");
            }
        }));
        Ok(())
    } else {
        work()
    }
}

/// Token-usage accounting for one finished call. The increment goes to the
/// in-memory `token_usage_cache` (the metrics worker flushes deltas batched), so
/// this never takes a SQLite writer lock. No-op when quota is disabled, usage is
/// absent, or the event has no resolved model (a flow/session-level row -
/// per-node LLM events own the attribution, so bumping here would mis-attribute
/// and double-count).
fn bump_token_usage_for(
    quota_enabled: bool,
    node_id: &str,
    org_id: &str,
    user_id: &str,
    model_id: &str,
    usage: Option<&UsageBooking>,
) {
    if !quota_enabled {
        return;
    }
    let Some(usage) = usage else {
        return;
    };
    if model_id.trim().is_empty() {
        return;
    }
    match usage {
        UsageBooking::Chat(usage) => {
            crate::services::runtime::token_usage_cache::record_chat_usage(
                node_id,
                org_id,
                user_id,
                model_id,
                i64::from(usage.prompt_tokens),
                i64::from(usage.completion_tokens),
            )
        }
        UsageBooking::Embedding(tokens) => {
            crate::services::runtime::token_usage_cache::record_embedding_tokens(
                node_id, org_id, user_id, model_id, *tokens,
            )
        }
    }
}

/// What a finished call books against the quota counters: chat tokens count
/// toward `total_tokens`, embedding tokens have their own column.
enum UsageBooking {
    Chat(Usage),
    Embedding(i64),
}

impl UsageBooking {
    fn response_tokens(&self) -> Option<i64> {
        match self {
            Self::Chat(usage) => Some(i64::from(usage.completion_tokens)),
            Self::Embedding(_) => None,
        }
    }
}

fn insert_ai_audit_row(
    conn: &Connection,
    event_id: &str,
    result: &str,
    error_message: Option<&str>,
) -> Result<i64> {
    let event = super::repository::get_ai_event(conn, event_id)?
        .ok_or_else(|| anyhow!("brak compliance_ai_events dla {event_id}"))?;
    let timestamp = chrono::Utc::now().format("%Y-%m-%d %H:%M:%S").to_string();
    let resource_id = event.event_id.as_str();
    let hash_input = crate::audit::chain::AuditRowHashInput {
        user_id: event.user_id.as_deref(),
        addon_id: event.addon_id.as_deref(),
        instance_id: event.instance_id.as_deref(),
        action: "ai.completion",
        resource: None,
        resource_type: Some("compliance_ai_event"),
        resource_id: Some(resource_id),
        result: Some(result),
        error_message,
        details: None,
        ip_address: None,
        node_id: Some(event.node_id.as_str()),
        severity: Some("info"),
        risk_class: "B",
        related_claim_id: None,
        request_id: Some(event.request_id.as_str()),
        timestamp: &timestamp,
    };
    let (prev_hash, hash) = crate::audit::chain::compute_chain_for_insert(conn, &hash_input)?;
    conn.execute(
        "INSERT INTO audit_log \
            (timestamp, user_id, addon_id, instance_id, action, resource_type, resource_id, result, error_message, severity, risk_class, request_id, org_id, node_id, prev_hash, hash) \
         VALUES (?1, ?2, ?3, ?4, 'ai.completion', 'compliance_ai_event', ?5, ?6, ?7, 'info', 'B', ?8, ?9, ?10, ?11, ?12)",
        params![
            timestamp,
            event.user_id,
            event.addon_id,
            event.instance_id,
            resource_id,
            result,
            error_message,
            event.request_id,
            event.org_id,
            event.node_id,
            prev_hash,
            hash,
        ],
    )?;
    Ok(conn.last_insert_rowid())
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::api::openai::types::{Choice, Message, Usage};
    use crate::db::migrations;
    use std::sync::Arc;

    fn db() -> DbPool {
        let conn = Connection::open_in_memory().expect("baza testowa");
        migrations::run(&conn).expect("migracje");
        Arc::new(crate::db::Db::from_connection(conn))
    }

    #[test]
    fn ai_gateway_zapisuje_prompt_odpowiedz_i_audit() {
        let db = db();
        let gateway = AiGateway::new(db.clone(), "node-test", true);
        let request = ChatCompletionRequest {
            reasoning_effort: None,
            modalities: None,
            audio: None,
            model: "bielik".to_string(),
            messages: vec![Message {
                role: "user".to_string(),
                content: Some(MessageContent::Text("Cześć".to_string())),
                ..Default::default()
            }],
            temperature: None,
            max_tokens: None,
            top_p: None,
            frequency_penalty: None,
            presence_penalty: None,
            stop: None,
            stream: false,
            stream_options: None,
            user: None,
            response_format: None,
            tools: None,
            tool_choice: None,
            n: None,
            memory_options: None,
            audio_input: None,
            extra: Default::default(),
        };
        let handle = gateway
            .start_chat_event(&request, None, None)
            .expect("start event");
        let response = ChatCompletionResponse {
            id: "resp-1".to_string(),
            object: "chat.completion".to_string(),
            created: 1,
            model: "bielik".to_string(),
            choices: vec![Choice {
                index: 0,
                message: Message {
                    role: "assistant".to_string(),
                    content: Some(MessageContent::Text("Dzień dobry".to_string())),
                    ..Default::default()
                },
                finish_reason: Some("stop".to_string()),
                logprobs: None,
            }],
            usage: Some(Usage {
                prompt_tokens: 3,
                completion_tokens: 4,
                total_tokens: 7,
            }),
            system_fingerprint: None,
            transcribed_text: None,
            speaker_id: None,
            speaker_name: None,
            speaker_confidence: None,
            detected_intent: None,
            detected_tools: None,
        };
        handle.finish_success(&response).expect("finish event");

        let conn = db.read().expect("db lock");
        let status: String = conn
            .query_row(
                "SELECT status FROM compliance_ai_events WHERE event_id = ?1",
                params![handle.event_id()],
                |row| row.get(0),
            )
            .expect("event status");
        let payload_count: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM compliance_ai_payloads WHERE event_id = ?1",
                params![handle.event_id()],
                |row| row.get(0),
            )
            .expect("payload count");
        let audit_count: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM audit_log WHERE resource_id = ?1 AND action = 'ai.completion'",
                params![handle.event_id()],
                |row| row.get(0),
            )
            .expect("audit count");

        assert_eq!(status, "success");
        assert_eq!(payload_count, 2);
        assert_eq!(audit_count, 1);
        drop(conn);

        let private = gateway.with_private_documents();
        let hidden = private.start_chat_event(&request, None, None).unwrap();
        hidden.finish_success(&response).unwrap();
        let failed = private.start_chat_event(&request, None, None).unwrap();
        failed
            .finish_failed("failed on a private fragment")
            .unwrap();
        let conn = db.read().unwrap();
        let protected: (i64, i64) = conn
            .query_row(
                "SELECT count(*),sum(token_count) FROM compliance_ai_payloads \
             WHERE event_id=?1 AND content_redacted=1 AND content_text=?2",
                params![hidden.event_id(), PRIVATE_CONTENT],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(protected, (2, 4));
        let failure: String = conn.query_row(
            "SELECT error_message FROM audit_log WHERE resource_id=?1 AND action='ai.completion'",
            [failed.event_id()],
            |r| r.get(0),
        ).unwrap();
        assert_eq!(failure, PRIVATE_CONTENT);
    }

    fn make_quota_unreadable(db: &DbPool) {
        crate::db::repository::create_token_quota(
            db,
            &crate::db::models::NewTokenQuota {
                org_id: crate::services::org::DEFAULT_ORG_ID,
                scope_type: "org",
                subject_id: None,
                model_id: None,
                period: "daily",
                max_total_tokens: 1_000,
                is_active: true,
            },
        )
        .expect("quota");
        db.write()
            .unwrap()
            .execute("UPDATE token_quota SET max_total_tokens = X'00'", [])
            .expect("corrupt quota");
    }

    fn quota_context() -> AiGatewayContext {
        AiGatewayContext {
            org_id: Some(crate::services::org::DEFAULT_ORG_ID.to_owned()),
            ..Default::default()
        }
    }

    pub(crate) fn unreadable_quota_error() -> anyhow::Error {
        let db = db();
        make_quota_unreadable(&db);
        AiGateway::new(db, "node-test", true)
            .check_token_quota("bielik", None, Some(&quota_context()))
            .expect_err("unreadable quota")
    }

    #[test]
    fn an_unreadable_quota_is_a_read_error_not_a_spent_quota() {
        let error = unreadable_quota_error();
        assert!(
            error.downcast_ref::<QuotaReadError>().is_some(),
            "{error:#}"
        );
        assert!(error.downcast_ref::<crate::error::CoreError>().is_none());
    }
}
