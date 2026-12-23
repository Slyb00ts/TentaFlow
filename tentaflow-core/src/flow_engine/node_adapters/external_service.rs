// ===== File: flow_engine/node_adapters/external_service.rs - block "external_service": calls a system an administrator allowed =====
//
// The block names a service from the list in the settings; where it lies and
// how to log in stays there (`crate::external_services`). The author writes the
// path below the service's address and fills it, the headers and the body from
// the message with CEL expressions.
//
// Two ways out: `full` with the JSON answer, `error` with what went wrong. An
// `error` port nobody wired ends the run with the same reason.
//
// A call is repeated only when repeating is harmless: GET, HEAD, or any method
// whose call carries an `Idempotency-Key`.
//
// `wait` is for a service that starts a job and has its result later: the block
// asks for it (`poll`) or lets the service send it (`callback`). A flow waits
// here; a process step hands the wait over to the process store (`Hold`).

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use anyhow::{anyhow, Result};
use async_trait::async_trait;
use reqwest::header::{HeaderMap, HeaderName, HeaderValue, CONTENT_TYPE};
use reqwest::Method;
use serde::Deserialize;
use serde_json::{json, Value};

use crate::external_services::client::{self, Answer, Call, CallError};
use crate::external_services::waits::{
    self, answer_value, fault_outcome, field, status_outcome, CallbackToken, Handover, Hold,
    Outcome, Plan, PollPlan,
};
use crate::external_services::{self, ExternalServices, ExternalServicesSlot, Service};
use crate::flow_engine::dispatchers::SafeFailure;
use crate::flow_engine::envelope::{FlowEnvelope, FlowValue, NodeInput};
use crate::flow_engine::expr::{evaluate, flow_value_to_json, ExprScope};
use crate::flow_engine::node_adapter::{ExecutionContext, NodeAdapter, PortFailure, PortSpec};
use crate::flow_engine::node_adapters::data_protection::authorize_delivery;
use crate::flow_engine::types::{FlowDataType, FlowNode};
use crate::services::org::DEFAULT_ORG_ID;

pub const NODE_TYPE: &str = "external_service";
const ANSWERED: &str = "full";
const FAILED: &str = "error";
/// Which port the block answered on.
const PORT_META: &str = "external_service_port";
const STATUS_META: &str = "external_service_status";
/// Name the expressions read the one-time address under.
pub const CALLBACK_URL: &str = "callback_url";

const MAX_TIMEOUT_SECS: u64 = 600;
const MAX_RETRIES: u32 = 5;
const MAX_WAIT_SECS: u64 = 30 * 24 * 3600;
const MAX_POLL_EVERY_SECS: u64 = 3600;
/// The longest pause a service may ask for before the next try.
const MAX_BACKOFF: Duration = Duration::from_secs(60);
/// How long before the end of the run a call gives up.
const BEFORE_DEADLINE: Duration = Duration::from_millis(500);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
enum BodyMode {
    None,
    /// The whole message.
    Payload,
    Fields,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
enum BodyFormat {
    Json,
    Form,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Wait {
    None,
    Poll,
    Callback,
}

/// The block's configuration, as the editor stores it.
#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub service_id: String,
    method: String,
    path: String,
    path_params: BTreeMap<String, String>,
    query: BTreeMap<String, String>,
    headers: BTreeMap<String, String>,
    body_mode: BodyMode,
    body_format: BodyFormat,
    body_fields: BTreeMap<String, String>,
    timeout_secs: u64,
    retries: u32,
    wait: Wait,
    wait_limit_secs: u64,
    poll_path: String,
    poll_every_secs: u64,
    poll_field: String,
    poll_done: String,
    poll_failed: String,
    /// Only for a process step, which has no `error` port: a failed call is the
    /// result of the step instead of its incident.
    pub error_as_result: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            service_id: String::new(),
            method: "GET".into(),
            path: String::new(),
            path_params: BTreeMap::new(),
            query: BTreeMap::new(),
            headers: BTreeMap::new(),
            body_mode: BodyMode::None,
            body_format: BodyFormat::Json,
            body_fields: BTreeMap::new(),
            timeout_secs: 30,
            retries: 2,
            wait: Wait::None,
            wait_limit_secs: 600,
            poll_path: String::new(),
            poll_every_secs: 10,
            poll_field: "status".into(),
            poll_done: "done".into(),
            poll_failed: "failed".into(),
            error_as_result: false,
        }
    }
}

/// Why a block cannot be saved: `code` for the editor, which words it in the
/// author's language, and a text for a run. `name` is the part it is about.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{text}")]
pub struct SettingsError {
    pub code: &'static str,
    pub name: String,
    text: String,
}

fn wrong(code: &'static str, text: impl Into<String>) -> SettingsError {
    SettingsError {
        code,
        name: String::new(),
        text: text.into(),
    }
}

fn require(ok: bool, code: &'static str, text: impl Into<String>) -> Result<(), SettingsError> {
    if ok {
        Ok(())
    } else {
        Err(wrong(code, text))
    }
}

impl Settings {
    /// Reads and checks the configuration. What passes here can run, apart from
    /// what the message decides.
    pub fn parse(config: &Value) -> Result<Self, SettingsError> {
        let settings: Settings = serde_json::from_value(config.clone())
            .map_err(|error| wrong("value", format!("a setting has a wrong value: {error}")))?;
        settings.check()?;
        Ok(settings)
    }

    fn check(&self) -> Result<(), SettingsError> {
        require(
            !self.service_id.trim().is_empty(),
            "service",
            "choose the external service",
        )?;
        let method = self.method()?;
        let reads = matches!(method, Method::GET | Method::HEAD);
        require(
            !(reads && self.body_mode != BodyMode::None),
            "body",
            format!("a {method} call has no body; choose \"no body\" or another method"),
        )?;
        check_path(&self.path, |name| self.path_params.contains_key(name)).map_err(|name| {
            match name {
                Some(name) => SettingsError {
                    text: format!("the path part {{{name}}} has no value"),
                    code: "path_part",
                    name,
                },
                None => wrong("path", "the path must start with / and hold no ? or #"),
            }
        })?;
        for values in [
            &self.path_params,
            &self.query,
            &self.headers,
            &self.body_fields,
        ] {
            if let Some((name, _)) = values.iter().find(|(_, value)| value.trim().is_empty()) {
                return Err(SettingsError {
                    text: format!("\"{name}\" has no value"),
                    code: "empty",
                    name: name.clone(),
                });
            }
        }
        require(
            (1..=MAX_TIMEOUT_SECS).contains(&self.timeout_secs),
            "timeout",
            format!("the time limit of the call must be between 1 and {MAX_TIMEOUT_SECS} seconds"),
        )?;
        require(
            self.retries <= MAX_RETRIES,
            "retries",
            format!("the call can be repeated at most {MAX_RETRIES} times"),
        )?;
        require(
            self.wait == Wait::None || (1..=MAX_WAIT_SECS).contains(&self.wait_limit_secs),
            "wait_limit",
            "the waiting limit must be between 1 second and 30 days",
        )?;
        if self.wait == Wait::Poll {
            require(
                !self.poll_path.is_empty() && check_path(&self.poll_path, |_| true).is_ok(),
                "poll_path",
                "enter the path that gives the result; it starts with / and holds no ? or #",
            )?;
            require(
                (1..=MAX_POLL_EVERY_SECS).contains(&self.poll_every_secs),
                "poll_every",
                format!("the result can be asked for every 1 to {MAX_POLL_EVERY_SECS} seconds"),
            )?;
            require(
                !self.poll_field.trim().is_empty() && !names(&self.poll_done).is_empty(),
                "poll_state",
                "enter the field and the value that mean the job is finished",
            )?;
        }
        Ok(())
    }

    fn method(&self) -> Result<Method, SettingsError> {
        Ok(match self.method.as_str() {
            "GET" => Method::GET,
            "HEAD" => Method::HEAD,
            "POST" => Method::POST,
            "PUT" => Method::PUT,
            "PATCH" => Method::PATCH,
            "DELETE" => Method::DELETE,
            _ => return Err(wrong("method", "choose the method of the call")),
        })
    }

    pub fn waits(&self) -> bool {
        self.wait != Wait::None
    }

    pub fn waits_for_callback(&self) -> bool {
        self.wait == Wait::Callback
    }

    pub fn wait_limit(&self) -> Duration {
        Duration::from_secs(self.wait_limit_secs)
    }

    /// The headers the message sets, by name.
    pub fn header_names(&self) -> impl Iterator<Item = &str> {
        self.headers.keys().map(String::as_str)
    }
}

fn check_path(path: &str, known: impl Fn(&str) -> bool) -> std::result::Result<(), Option<String>> {
    let parts = client::path_names(path);
    if let Some(name) = parts.iter().find(|name| !known(name)) {
        return Err(Some(name.clone()));
    }
    let values: Vec<_> = parts
        .into_iter()
        .map(|name| (name, "x".to_string()))
        .collect();
    client::join("https://service.invalid", path, &values)
        .map(|_| ())
        .map_err(|_| None)
}

fn names(list: &str) -> Vec<String> {
    list.split(',')
        .map(|name| name.trim().to_string())
        .filter(|name| !name.is_empty())
        .collect()
}

/// One value of the message, as the text a path, a query or a header holds.
fn as_text(value: Value) -> Option<String> {
    match value {
        Value::Null => None,
        Value::String(text) => Some(text),
        other => Some(other.to_string()),
    }
}

/// The parts of the call the message decides, before the service is known.
struct Filled {
    method: Method,
    path: Vec<(String, String)>,
    query: Vec<(String, String)>,
    headers: Vec<(String, String)>,
    body: Option<(&'static str, Vec<u8>)>,
}

fn fill(settings: &Settings, scope: &ExprScope) -> Result<Filled> {
    let read = |group: &str, name: &str, expression: &str| -> Result<Value> {
        evaluate(expression, scope, None)
            .map_err(|error| anyhow!("external_service: {group} '{name}': {error}"))
    };
    let texts =
        |group: &str, entries: &BTreeMap<String, String>| -> Result<Vec<(String, String)>> {
            let mut filled = Vec::new();
            for (name, expression) in entries {
                if let Some(text) = as_text(read(group, name, expression)?) {
                    filled.push((name.clone(), text));
                }
            }
            Ok(filled)
        };
    let content = match settings.body_mode {
        BodyMode::None => None,
        BodyMode::Payload => Some(flow_value_to_json(scope.payload)),
        BodyMode::Fields => {
            let mut body = json!({});
            for (name, expression) in &settings.body_fields {
                put(&mut body, name, read("body field", name, expression)?)?;
            }
            Some(body)
        }
    };
    let body = match (content, settings.body_format) {
        (None, _) => None,
        (Some(content), BodyFormat::Json) => {
            Some(("application/json", serde_json::to_vec(&content)?))
        }
        (Some(Value::Object(fields)), BodyFormat::Form) => {
            let mut form = url::form_urlencoded::Serializer::new(String::new());
            for (name, value) in fields {
                if let Some(text) = as_text(value) {
                    form.append_pair(&name, &text);
                }
            }
            Some((
                "application/x-www-form-urlencoded",
                form.finish().into_bytes(),
            ))
        }
        (Some(_), BodyFormat::Form) => {
            return Err(anyhow!(
                "external_service: a form needs a message with named fields"
            ));
        }
    };
    Ok(Filled {
        method: settings.method()?,
        path: texts("path part", &settings.path_params)?,
        query: texts("parameter", &settings.query)?,
        headers: texts("header", &settings.headers)?,
        body,
    })
}

/// Puts a value under a dotted name, making the objects on the way.
fn put(body: &mut Value, name: &str, value: Value) -> Result<()> {
    let mut place = body;
    for part in name.split('.') {
        place = place
            .as_object_mut()
            .ok_or_else(|| {
                anyhow!("external_service: body field '{name}' lies inside a plain value")
            })?
            .entry(part.to_string())
            .or_insert_with(|| json!({}));
    }
    *place = value;
    Ok(())
}

fn build(
    service: &Service,
    settings: &Settings,
    filled: Filled,
) -> std::result::Result<Call, Outcome> {
    let mut url = client::join(&service.form.base_url, &settings.path, &filled.path)
        .map_err(fault_outcome)?;
    if !filled.query.is_empty() {
        url.query_pairs_mut().extend_pairs(&filled.query);
    }
    let mut headers = HeaderMap::new();
    if let Some((kind, _)) = &filled.body {
        headers.insert(CONTENT_TYPE, HeaderValue::from_static(kind));
    }
    for (name, value) in &filled.headers {
        let (header, value) =
            client::message_header(&service.form.login, name, value).map_err(|reason| {
                Outcome::Failed {
                    code: "header".into(),
                    message: format!("header {name}: {reason}"),
                    status: None,
                    body: Value::Null,
                }
            })?;
        headers.insert(header, value);
    }
    Ok(Call {
        method: filled.method,
        url,
        headers,
        body: filled.body.map(|(_, body)| body),
        timeout: Duration::from_secs(settings.timeout_secs),
    })
}

enum Called {
    Answered(Answer),
    Failed(CallError),
}

/// Makes the call, again after a passing failure when that is harmless and the
/// run has time for it. The call ends shortly before the run would be cut off, so
/// the author reads that the service was slow and not that the run was stopped.
async fn call_with_retries(
    services: &ExternalServices,
    service: &Service,
    mut call: Call,
    retries: u32,
    deadline: Option<Instant>,
) -> Called {
    let timeout = call.timeout;
    let harmless = matches!(call.method, Method::GET | Method::HEAD)
        || call
            .headers
            .contains_key(HeaderName::from_static("idempotency-key"));
    let mut attempt = 0;
    loop {
        if let Some(deadline) = deadline {
            let left = deadline.saturating_duration_since(Instant::now());
            call.timeout = timeout
                .min(left.saturating_sub(BEFORE_DEADLINE))
                .max(BEFORE_DEADLINE);
        }
        let result = services.call(service, &call).await;
        let asked_pause = match &result {
            Ok(answer) if matches!(answer.status.as_u16(), 429 | 502 | 503 | 504) => {
                answer.retry_after
            }
            Err(CallError {
                fault: client::Fault::Network | client::Fault::Timeout | client::Fault::Protocol,
                ..
            }) => None,
            Ok(_) | Err(_) => return finish(result),
        };
        if !harmless || attempt >= retries {
            return finish(result);
        }
        let pause = asked_pause
            .unwrap_or(Duration::from_secs(1 << attempt))
            .min(MAX_BACKOFF);
        if deadline.is_some_and(|deadline| Instant::now() + pause + 2 * BEFORE_DEADLINE >= deadline)
        {
            return finish(result);
        }
        attempt += 1;
        tracing::info!(service = %service.id, attempt, "external service: calling again after a passing failure");
        tokio::time::sleep(pause).await;
    }
}

fn finish(result: std::result::Result<Answer, CallError>) -> Called {
    match result {
        Ok(answer) => Called::Answered(answer),
        Err(error) => Called::Failed(error),
    }
}

pub struct ExternalServiceNodeAdapter {
    services: ExternalServicesSlot,
}

impl ExternalServiceNodeAdapter {
    pub fn new(services: ExternalServicesSlot) -> Self {
        Self { services }
    }

    /// The service, if whoever the run belongs to may use it now.
    async fn open(
        &self,
        services: &std::sync::Arc<ExternalServices>,
        settings: &Settings,
        ctx: &ExecutionContext,
    ) -> Result<Service> {
        let services = services.clone();
        let org = ctx
            .org_id
            .clone()
            .unwrap_or_else(|| DEFAULT_ORG_ID.to_string());
        let service_id = settings.service_id.trim().to_string();
        let (kind, actor, user) = (
            ctx.actor_kind,
            ctx.actor_id.clone(),
            ctx.actor_user_id.clone(),
        );
        let opened = tokio::task::spawn_blocking(move || {
            let principal = external_services::principal(
                services.db(),
                kind,
                actor.as_deref(),
                user.as_deref(),
            )
            .map_err(|_| external_services::OpenError::Unavailable)?;
            services.open(&org, &service_id, principal.as_ref())
        })
        .await?;
        opened.map_err(|error| plain_failure(error.to_string()))
    }

    /// Makes the call and, when the service finishes later, waits for it.
    async fn perform(
        &self,
        services: &ExternalServices,
        service: &Service,
        settings: &Settings,
        input: &FlowEnvelope,
        hold: Option<&Hold>,
        ctx: &ExecutionContext,
    ) -> Result<Finished> {
        let started = Instant::now();
        // The address exists before the call: the result may come back faster
        // than the answer to the call.
        let mut listening = None;
        let mut callback_url = hold.and_then(|hold| hold.callback_url.clone());
        if settings.waits_for_callback() && hold.is_none() {
            let token = CallbackToken::new();
            callback_url = Some(
                services
                    .callback_url(service, &token)
                    .ok_or_else(|| plain_failure(waits::NO_CALLBACK_ADDRESS.to_string()))?,
            );
            listening = Some(services.callbacks.listen(&token));
        }
        let extras: Vec<(&str, Value)> = callback_url
            .iter()
            .map(|url| (CALLBACK_URL, json!(url)))
            .collect();
        let scope = ExprScope {
            vars: &input.variables,
            payload: &input.payload,
            artifacts: &input.artifacts,
            meta: &input.meta,
            extras: &extras,
        };
        let call = match build(service, settings, fill(settings, &scope)?) {
            Ok(call) => call,
            Err(outcome) => return Ok(Finished::Known(outcome, None)),
        };
        let reads = matches!(call.method, Method::GET | Method::HEAD);
        if let (Some(hold), false) = (hold, reads) {
            // Stands when this run is stopped in the middle of the call.
            hold.tell(Handover::Unclear);
        }
        let deadline = ctx.effective_deadline();
        let answer =
            match call_with_retries(services, service, call, settings.retries, deadline).await {
                Called::Answered(answer) => answer,
                Called::Failed(error) if error.sent && !reads => {
                    return Ok(Finished::Unclear(fault_outcome(error.fault)));
                }
                Called::Failed(error) => {
                    return Ok(Finished::Known(fault_outcome(error.fault), None));
                }
            };
        let status = answer.status.as_u16();
        let body = answer_value(&answer);
        if !answer.status.is_success() {
            return Ok(Finished::Known(status_outcome(status, body), Some(status)));
        }
        let plan = match settings.wait {
            Wait::None => return Ok(Finished::Known(Outcome::Done { body }, Some(status))),
            Wait::Callback => Plan::Callback,
            Wait::Poll => match poll_plan(settings, &body) {
                Ok(plan) => Plan::Poll(plan),
                Err(outcome) => return Ok(Finished::Known(outcome, Some(status))),
            },
        };
        if let Some(hold) = hold {
            hold.tell(Handover::Waiting(plan));
            return Ok(Finished::HandedOver);
        }
        let limit = started + settings.wait_limit();
        let limit = deadline.map_or(limit, |end| {
            limit.min(end.checked_sub(BEFORE_DEADLINE).unwrap_or(end))
        });
        let outcome = wait_here(services, service, &plan, listening, limit, ctx).await;
        Ok(Finished::Known(outcome, Some(status)))
    }
}

enum Finished {
    Known(Outcome, Option<u16>),
    /// The service may have taken a call that changes something there.
    Unclear(Outcome),
    /// The process store waits from here on.
    HandedOver,
}

/// Fills the path of the result from the answer to the call.
fn poll_plan(settings: &Settings, answer: &Value) -> std::result::Result<PollPlan, Outcome> {
    let values: Vec<(String, String)> = client::path_names(&settings.poll_path)
        .into_iter()
        .filter_map(|name| {
            let text = as_text(field(answer, &name)?.clone())?;
            Some((name, text))
        })
        .collect();
    let path = client::join("https://service.invalid", &settings.poll_path, &values)
        .map(|url| url.path().to_string())
        .map_err(|_| Outcome::Failed {
            code: "path".into(),
            message: "the service started the job, but its answer has no field the path of the result needs".into(),
            status: None,
            body: answer.clone(),
        })?;
    Ok(PollPlan {
        path,
        every_secs: settings.poll_every_secs,
        timeout_secs: settings.timeout_secs,
        field: settings.poll_field.trim().to_string(),
        done: names(&settings.poll_done),
        failed: names(&settings.poll_failed),
    })
}

async fn wait_here(
    services: &ExternalServices,
    service: &Service,
    plan: &Plan,
    listening: Option<waits::Listening>,
    limit: Instant,
    ctx: &ExecutionContext,
) -> Outcome {
    let result = async {
        match (plan, listening) {
            (Plan::Poll(plan), _) => loop {
                tokio::time::sleep(Duration::from_secs(plan.every_secs)).await;
                if let Some(outcome) = waits::poll(services, service, plan).await {
                    return outcome;
                }
            },
            (Plan::Callback, Some(mut listening)) => match (&mut listening.answer).await {
                Ok(body) => Outcome::Done { body },
                Err(_) => Outcome::too_late(),
            },
            (Plan::Callback, None) => Outcome::too_late(),
        }
    };
    tokio::select! {
        outcome = result => outcome,
        _ = tokio::time::sleep_until(limit.into()) => Outcome::too_late(),
        _ = ctx.cancel_token.cancelled() => Outcome::Failed {
            code: "cancelled".into(),
            message: "the run was stopped while it waited for the service".into(),
            status: None,
            body: Value::Null,
        },
    }
}

/// A failure whose text holds nothing of the message.
fn plain_failure(reason: String) -> anyhow::Error {
    anyhow::Error::new(SafeFailure::new(
        format!("external_service: {reason}"),
        reason,
    ))
}

fn result_envelope(
    input: &FlowEnvelope,
    outcome: Outcome,
    status: Option<u16>,
) -> Result<FlowEnvelope> {
    let mut out = input.clone();
    out.meta.remove(STATUS_META);
    let status = match &outcome {
        Outcome::Failed {
            status: Some(status),
            ..
        } => Some(*status),
        _ => status,
    };
    let (payload, reason) = outcome.into_payload(status);
    let port = if reason.is_some() { FAILED } else { ANSWERED };
    out.payload = FlowValue::Json(payload);
    out.meta.insert(PORT_META.into(), json!(port));
    if let Some(status) = status {
        out.meta.insert(STATUS_META.into(), json!(status));
    }
    match reason {
        None => Ok(out),
        Some(reason) => Err(anyhow::Error::new(PortFailure {
            port: FAILED,
            envelope: Box::new(out),
            failure: SafeFailure::new(format!("external_service: {reason}"), reason),
        })),
    }
}

#[async_trait]
impl NodeAdapter for ExternalServiceNodeAdapter {
    fn node_type(&self) -> &str {
        NODE_TYPE
    }

    fn input_ports(&self) -> Vec<PortSpec> {
        vec![PortSpec::new("in", FlowDataType::Any)]
    }

    fn output_ports(&self) -> Vec<PortSpec> {
        vec![
            PortSpec::new(ANSWERED, FlowDataType::Json),
            PortSpec::new(FAILED, FlowDataType::Json),
        ]
    }

    fn active_output_ports(
        &self,
        _node: &FlowNode,
        out: &FlowEnvelope,
    ) -> Option<std::collections::HashSet<String>> {
        let port = out
            .meta
            .get(PORT_META)
            .and_then(Value::as_str)
            .unwrap_or(ANSWERED);
        Some(std::iter::once(port.to_string()).collect())
    }

    async fn execute(
        &self,
        node: &FlowNode,
        inputs: &[NodeInput],
        ctx: &ExecutionContext,
    ) -> Result<FlowEnvelope> {
        let input = inputs
            .first()
            .ok_or_else(|| anyhow!("external_service node requires exactly 1 input edge"))?;
        let settings =
            Settings::parse(&node.config).map_err(|error| plain_failure(error.to_string()))?;
        let services = self.services.read().clone().ok_or_else(|| {
            plain_failure("external services are not available on this server".to_string())
        })?;
        let org = ctx.org_id.as_deref().unwrap_or(DEFAULT_ORG_ID);
        // Content anonymized for one place may go only there, and an external
        // service is not yet a place such content can be approved for.
        authorize_delivery(ctx, org, NODE_TYPE, &settings.service_id, "")
            .await
            .map_err(|refusal| {
                const REASON: &str = "anonymized content cannot be sent to an external service: \
                     data protection has no such approved destination";
                refusal.context(SafeFailure::new(
                    format!("external_service: {REASON}"),
                    REASON,
                ))
            })?;
        let service = self.open(&services, &settings, ctx).await?;
        let hold = services.holds.of(&ctx.request_id);
        let finished = self
            .perform(
                &services,
                &service,
                &settings,
                &input.envelope,
                hold.as_deref(),
                ctx,
            )
            .await?;
        match (finished, hold) {
            (Finished::Known(outcome, status), Some(hold)) => {
                hold.tell(Handover::Finished(outcome, status));
                Ok((*input.envelope).clone())
            }
            (Finished::Known(outcome, status), None) => {
                result_envelope(&input.envelope, outcome, status)
            }
            (Finished::Unclear(outcome), _) => result_envelope(&input.envelope, outcome, None),
            (Finished::HandedOver, _) => Ok((*input.envelope).clone()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_block_that_cannot_make_its_call_says_what_is_missing() {
        let refused = |config: Value| {
            let error = Settings::parse(&config).expect_err(&config.to_string());
            (error.code, error.name)
        };
        for (config, code, name) in [
            (json!({}), "service", ""),
            (
                json!({"service_id": "s", "body_mode": "payload"}),
                "body",
                "",
            ),
            (
                json!({"service_id": "s", "path": "/a/{id}"}),
                "path_part",
                "id",
            ),
            (json!({"service_id": "s", "path": "a?b=1"}), "path", ""),
            (
                json!({"service_id": "s", "query": {"od": " "}}),
                "empty",
                "od",
            ),
            (json!({"service_id": "s", "retries": 6}), "retries", ""),
            (json!({"service_id": "s", "wait": "poll"}), "poll_path", ""),
            (json!({"service_id": "s", "retries": "x"}), "value", ""),
        ] {
            assert_eq!(
                refused(config.clone()),
                (code, name.to_string()),
                "{config}"
            );
        }
        Settings::parse(
            &json!({"service_id": "s", "path": "/a/{id}", "path_params": {"id": "payload.id"},
            "wait": "poll", "poll_path": "/jobs/{id}"}),
        )
        .expect("a complete block");
    }
}
