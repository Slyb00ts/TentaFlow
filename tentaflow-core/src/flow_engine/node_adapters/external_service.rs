// ===== File: flow_engine/node_adapters/external_service.rs - block "external_service": calls a system an administrator allowed =====
//
// The block names a service from the list in the settings; where it lies and
// how to log in stays there (`crate::external_services`). The author writes the
// path below the service's address and fills it, the headers and the body from
// the message with CEL expressions.
//
// A SOAP service has operations instead of paths: the block names one and fills
// its message in, and `external_services::soap` writes and reads the envelopes.
//
// Two ways out: `full` with the JSON answer, `error` with what went wrong. An
// `error` port nobody wired ends the run with the same reason.
//
// A call is repeated only when repeating is harmless: GET, HEAD, an operation
// its author says only reads, or any call that carries an `Idempotency-Key`.
//
// `wait` is for a service that starts a job and has its result later: the block
// asks for it (`poll`) or lets the service send it (`callback`). A flow waits
// here; a process step hands the wait over to the process store (`Hold`).
//
// Content anonymized for a destination goes out only under a consent for this
// service and address (`external_services::release`). A refusal stops the run: it
// is no answer of the service, so it does not leave by `error`.

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{anyhow, Result};
use async_trait::async_trait;
use reqwest::header::{HeaderMap, HeaderName, HeaderValue, CONTENT_TYPE};
use reqwest::Method;
use serde::Deserialize;
use serde_json::{json, Value};

use crate::external_services::client::{self, Answer, Call, CallError};
use crate::external_services::release::Consent;
use crate::external_services::soap::{self, Question};
use crate::external_services::waits::{
    self, answer_value, fault_outcome, field, status_outcome, CallbackToken, Handover, Hold,
    Outcome, Plan, PollPlan,
};
use crate::external_services::{self, ExternalServices, ExternalServicesSlot, Service};
use crate::flow_engine::dispatchers::SafeFailure;
use crate::flow_engine::envelope::{FlowEnvelope, FlowValue, NodeInput};
use crate::flow_engine::expr::{evaluate, flow_value_to_json, ExprScope};
use crate::flow_engine::node_adapter::{ExecutionContext, NodeAdapter, PortFailure, PortSpec};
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
    /// Name of the operation of a SOAP service; empty for any other call.
    pub soap_operation: String,
    /// The author says that the operation changes nothing, so it may be asked
    /// again. A description does not tell.
    only_reads: bool,
    method: String,
    path: String,
    path_params: BTreeMap<String, String>,
    query: BTreeMap<String, String>,
    headers: BTreeMap<String, String>,
    body_mode: BodyMode,
    body_format: BodyFormat,
    body_fields: BTreeMap<String, String>,
    /// Names of the body fields that are left out when they come out empty.
    /// Any other field goes as `null` then, which tells a service to clear it.
    skip_empty: Vec<String>,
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
            soap_operation: String::new(),
            only_reads: false,
            method: "GET".into(),
            path: String::new(),
            path_params: BTreeMap::new(),
            query: BTreeMap::new(),
            headers: BTreeMap::new(),
            body_mode: BodyMode::None,
            body_format: BodyFormat::Json,
            body_fields: BTreeMap::new(),
            skip_empty: Vec::new(),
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
        let has_no_body = matches!(method, Method::GET | Method::HEAD);
        require(
            !(has_no_body && self.body_mode != BodyMode::None),
            "body",
            format!("a {method} call has no body; choose \"no body\" or another method"),
        )?;
        if self.calls_operation() {
            require(
                self.path.is_empty() && self.query.is_empty(),
                "operation_path",
                "an operation is called at the address of the service, without a path and parameters",
            )?;
            require(
                self.wait != Wait::Poll,
                "operation_poll",
                "nobody can ask for the result of an operation later; the service can only send it",
            )?;
        }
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

    /// Whether the block calls a SOAP service.
    pub fn calls_operation(&self) -> bool {
        !self.soap_operation.trim().is_empty()
    }

    fn method(&self) -> Result<Method, SettingsError> {
        if self.calls_operation() {
            return Ok(Method::POST);
        }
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

    /// Whether the call changes nothing in the service.
    fn reads(&self) -> Result<bool, SettingsError> {
        Ok(self.only_reads || matches!(self.method()?, Method::GET | Method::HEAD))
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

/// The message as the call reads it. A text that holds a JSON document (typed
/// into a trial, written by a model) is that document: its fields have names,
/// and it goes out as itself, not as a quoted text.
fn document(payload: &FlowValue) -> Cow<'_, FlowValue> {
    match payload {
        FlowValue::Text(text) if text.trim_start().starts_with(['{', '[']) => {
            serde_json::from_str(text).map_or(Cow::Borrowed(payload), |value| {
                Cow::Owned(FlowValue::Json(value))
            })
        }
        other => Cow::Borrowed(other),
    }
}

/// The parts of the call the message decides, before the service is known.
struct Filled {
    method: Method,
    path: Vec<(String, String)>,
    query: Vec<(String, String)>,
    headers: Vec<(String, String)>,
    body: Option<Value>,
}

fn fill(settings: &Settings, scope: &ExprScope) -> Result<Filled> {
    let read = |group: &str, name: &str, expression: &str| -> Result<Value> {
        evaluate(expression, scope, None).map_err(|error| {
            anyhow!(external_services::reason(
                "value",
                &format!("{group} '{name}': {error}")
            ))
        })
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
    let body = match settings.body_mode {
        BodyMode::None => None,
        BodyMode::Payload => Some(flow_value_to_json(scope.payload)),
        BodyMode::Fields => {
            let mut body = json!({});
            for (name, expression) in &settings.body_fields {
                let value = read("body field", name, expression)?;
                if !(value.is_null() && settings.skip_empty.contains(name)) {
                    put(&mut body, name, value)?;
                }
            }
            Some(body)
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
                let sentence = format!("body field '{name}' lies inside a plain value");
                anyhow!(external_services::reason("value", &sentence))
            })?
            .entry(part.to_string())
            .or_insert_with(|| json!({}));
    }
    *place = value;
    Ok(())
}

/// Work over a whole message or a whole description, off the async worker.
async fn off_worker<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> Result<T> {
    Ok(tokio::task::spawn_blocking(work).await?)
}

/// The body as it goes over the wire, with its content type.
fn encode(body: Value, format: BodyFormat) -> Result<(&'static str, Vec<u8>)> {
    match (body, format) {
        (body, BodyFormat::Json) => Ok(("application/json", serde_json::to_vec(&body)?)),
        (Value::Object(fields), BodyFormat::Form) => {
            let mut form = url::form_urlencoded::Serializer::new(String::new());
            for (name, value) in fields {
                if let Some(text) = as_text(value) {
                    form.append_pair(&name, &text);
                }
            }
            Ok((
                "application/x-www-form-urlencoded",
                form.finish().into_bytes(),
            ))
        }
        (_, BodyFormat::Form) => Err(anyhow!(external_services::reason(
            "form",
            "a form needs a message with named fields"
        ))),
    }
}

fn build(
    service: &Service,
    settings: &Settings,
    filled: Filled,
    body: Option<(&'static str, Vec<u8>)>,
) -> std::result::Result<Call, Outcome> {
    let mut url = client::join(&service.form.base_url, &settings.path, &filled.path)
        .map_err(fault_outcome)?;
    if !filled.query.is_empty() {
        url.query_pairs_mut().extend_pairs(&filled.query);
    }
    let mut headers = HeaderMap::new();
    if let Some((kind, _)) = &body {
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
        body: body.map(|(_, body)| body),
        timeout: Duration::from_secs(settings.timeout_secs),
    })
}

enum Called {
    Answered(Answer),
    Failed(CallError),
    /// The question cannot be put into a message.
    Refused(Outcome),
}

/// Makes the call, again after a passing failure when that is harmless, still
/// allowed and the run has time for it. The call ends shortly before the run would be cut off, so
/// the author reads that the service was slow and not that the run was stopped.
/// Every try of a SOAP call is a new message: a service refuses one whose
/// one-time number it has seen.
async fn call_with_retries(
    consent: &Consent<'_>,
    mut call: Call,
    question: Option<&Arc<Question>>,
    settings: &Settings,
    deadline: Option<Instant>,
) -> Result<Called> {
    let Consent {
        services, service, ..
    } = consent;
    let timeout = call.timeout;
    let harmless = settings.reads()?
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
        if let Some(question) = question.cloned() {
            let put = off_worker(move || question.put_into(&mut call).map(|()| call)).await?;
            call = match put {
                Ok(call) => call,
                Err(outcome) => return Ok(Called::Refused(outcome)),
            };
        }
        consent.check().await?;
        let result = services.call(service, &call).await;
        let asked_pause = match &result {
            Ok(answer) if matches!(answer.status.as_u16(), 429 | 502 | 503 | 504) => {
                answer.retry_after
            }
            Err(CallError {
                fault: client::Fault::Network | client::Fault::Timeout | client::Fault::Protocol,
                ..
            }) => None,
            Ok(_) | Err(_) => return Ok(finish(result)),
        };
        if !harmless || attempt >= settings.retries {
            return Ok(finish(result));
        }
        let pause = asked_pause
            .unwrap_or(Duration::from_secs(1 << attempt))
            .min(MAX_BACKOFF);
        if deadline.is_some_and(|deadline| Instant::now() + pause + 2 * BEFORE_DEADLINE >= deadline)
        {
            return Ok(finish(result));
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
        services: &Arc<ExternalServices>,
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
        consent: &Consent<'_>,
        settings: &Settings,
        input: &FlowEnvelope,
        hold: Option<&Hold>,
    ) -> Result<Finished> {
        let Consent {
            services,
            service,
            ctx,
        } = consent;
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
        let payload = document(&input.payload);
        let scope = ExprScope {
            vars: &input.variables,
            payload: &payload,
            artifacts: &input.artifacts,
            meta: &input.meta,
            extras: &extras,
        };
        let mut filled = fill(settings, &scope)?;
        let named = [&filled.path, &filled.query, &filled.headers]
            .into_iter()
            .flatten()
            .cloned()
            .collect();
        let answer_to = callback_url
            .clone()
            .filter(|_| settings.waits_for_callback());
        let body = consent
            .protect(named, filled.body.take(), callback_url)
            .await?;
        let (body, said) = match settings.calls_operation() {
            true => (None, body.unwrap_or_default()),
            false => {
                let encoded = body.map(|body| encode(body, settings.body_format));
                (encoded.transpose()?, Value::Null)
            }
        };
        let call = match build(service, settings, filled, body) {
            Ok(call) => call,
            Err(outcome) => return Ok(Finished::Known(outcome, None)),
        };
        let mut question = None;
        if settings.calls_operation() {
            let (services, service) = (Arc::clone(services), (*service).clone());
            let asked = soap::Asked {
                operation: settings.soap_operation.trim().to_string(),
                value: said,
                to: call.url.clone(),
                message_id: hold.and_then(|hold| hold.message_id.clone()),
                reply_to: answer_to,
            };
            match off_worker(move || Question::ask(&services, &service, asked)).await? {
                Ok(asked) => question = Some(Arc::new(asked)),
                Err(outcome) => return Ok(Finished::Known(outcome, None)),
            }
        }
        let reads = settings.reads()?;
        if let (Some(hold), false) = (hold, reads) {
            // Stands when this run is stopped in the middle of the call.
            hold.tell(Handover::Unclear);
        }
        let deadline = ctx.effective_deadline();
        let called =
            call_with_retries(consent, call, question.as_ref(), settings, deadline).await?;
        let answer = match called {
            Called::Answered(answer) => answer,
            Called::Refused(outcome) => return Ok(Finished::Known(outcome, None)),
            Called::Failed(error) if error.sent && !reads => {
                return Ok(Finished::Unclear(fault_outcome(error.fault)));
            }
            Called::Failed(error) => {
                return Ok(Finished::Known(fault_outcome(error.fault), None));
            }
        };
        let status = answer.status.as_u16();
        let known = |outcome| Ok(Finished::Known(outcome, Some(status)));
        let (outcome, settled) = match question.clone() {
            Some(question) => {
                let read = off_worker(move || question.read(&answer)).await?;
                (read.outcome, read.settled)
            }
            None => {
                let body = answer_value(&answer);
                match answer.status.is_success() {
                    true => (Outcome::Done { body }, false),
                    false => (status_outcome(status, body), true),
                }
            }
        };
        let plan = match (settings.wait, &outcome) {
            _ if settled => return known(outcome),
            (Wait::None, _) => return known(outcome),
            (Wait::Callback, _) => Plan::Callback,
            (Wait::Poll, Outcome::Done { body }) => match poll_plan(settings, body) {
                Ok(plan) => Plan::Poll(plan),
                Err(outcome) => return known(outcome),
            },
            (Wait::Poll, Outcome::Failed { .. }) => return known(outcome),
        };
        if let Some(hold) = hold {
            hold.tell(Handover::Waiting(plan));
            return Ok(Finished::HandedOver);
        }
        let limit = started + settings.wait_limit();
        let limit = deadline.map_or(limit, |end| {
            limit.min(end.checked_sub(BEFORE_DEADLINE).unwrap_or(end))
        });
        let outcome = wait_here(consent, &plan, listening, limit).await?;
        match question {
            Some(question) => known(off_worker(move || question.late(outcome)).await?),
            None => known(outcome),
        }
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
            code: "result_path".into(),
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
    consent: &Consent<'_>,
    plan: &Plan,
    listening: Option<waits::Listening>,
    limit: Instant,
) -> Result<Outcome> {
    let result = async {
        match (plan, listening) {
            (Plan::Poll(plan), _) => loop {
                tokio::time::sleep(Duration::from_secs(plan.every_secs)).await;
                consent.check().await?;
                let asked = waits::poll(consent.services, consent.service, plan).await;
                if let Some(outcome) = asked {
                    return Ok(outcome);
                }
            },
            (Plan::Callback, Some(mut listening)) => match (&mut listening.answer).await {
                Ok(body) => Ok(Outcome::Done { body }),
                Err(_) => Ok(Outcome::too_late()),
            },
            (Plan::Callback, None) => Ok(Outcome::too_late()),
        }
    };
    tokio::select! {
        outcome = result => outcome,
        _ = tokio::time::sleep_until(limit.into()) => Ok(Outcome::too_late()),
        _ = consent.ctx.cancel_token.cancelled() => Ok(Outcome::Failed {
            code: "cancelled".into(),
            message: "the run was stopped while it waited for the service".into(),
            status: None,
            body: Value::Null,
        }),
    }
}

/// A failure whose text holds nothing of the message.
fn plain_failure(reason: String) -> anyhow::Error {
    anyhow::Error::new(SafeFailure::new(reason.clone(), reason))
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
            failure: SafeFailure::new(reason.clone(), reason),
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
        let settings = Settings::parse(&node.config).map_err(|error| {
            plain_failure(external_services::reason("settings", &error.to_string()))
        })?;
        let services =
            self.services.read().clone().ok_or_else(|| {
                plain_failure(external_services::OpenError::Unavailable.to_string())
            })?;
        let service = self.open(&services, &settings, ctx).await?;
        let consent = Consent {
            ctx,
            services: &services,
            service: &service,
        };
        consent.check().await?;
        let hold = services.holds.of(&ctx.request_id);
        let finished = tokio::select! {
            finished = self.perform(&consent, &settings, &input.envelope, hold.as_deref()) => finished?,
            refusal = consent.withdrawn() => return Err(refusal),
        };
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
    use crate::external_services::testing::{
        add, consent, form, released, services, withdraw, ORG,
    };
    use crate::flow_engine::node_adapter::test_support::stub_ctx;
    use wiremock::matchers::path;
    use wiremock::{Mock, MockServer, Request, ResponseTemplate};

    /// The consent is withdrawn while the first answer is on its way.
    #[tokio::test]
    async fn a_withdrawn_consent_stops_the_next_try_the_next_question_and_the_waiting() {
        let server = MockServer::start().await;
        let services = services();
        for (at, status) in [("/busy", 503), ("/state", 200)] {
            let db = services.db().clone();
            Mock::given(path(at))
                .respond_with(move |_: &Request| {
                    withdraw(&db);
                    ResponseTemplate::new(status)
                        .insert_header("Retry-After", "0")
                        .set_body_json(json!({"status": "running"}))
                })
                .expect(1)
                .mount(&server)
                .await;
        }
        let id = add(&services, form(&server.uri()), None, None);
        let service = services.load(ORG, &id).unwrap();
        let mut ctx = stub_ctx();
        ctx.evidence = Some((services.db().clone(), "node".into()));
        ctx.releases.insert(released(&id, &server.uri()));
        let consent_now = Consent {
            ctx: &ctx,
            services: &services,
            service: &service,
        };
        let approve = || {
            let clear = "DELETE FROM compliance_releases";
            services.db().write().unwrap().execute(clear, []).unwrap();
            consent(&services, &id, &server.uri(), json!({"format": "text"}));
        };
        let settings = |extra: Value| Settings::parse(&extra).unwrap();
        let withdrawn = |error: anyhow::Error| {
            assert!(
                error.to_string().contains("release_not_approved"),
                "{error}"
            );
        };

        approve();
        let read = settings(json!({"service_id": id, "path": "/busy", "retries": 3}));
        let filled = Filled {
            method: Method::GET,
            path: vec![],
            query: vec![],
            headers: vec![],
            body: None,
        };
        let Ok(call) = build(&service, &read, filled, None) else {
            panic!("a complete call");
        };
        withdrawn(
            call_with_retries(&consent_now, call, None, &read, None)
                .await
                .err()
                .expect("the second try is refused"),
        );

        approve();
        let polled = settings(
            json!({"service_id": id, "wait": "poll", "poll_path": "/state",
            "poll_every_secs": 1}),
        );
        let plan = Plan::Poll(poll_plan(&polled, &json!({})).unwrap());
        let limit = Instant::now() + Duration::from_secs(20);
        withdrawn(
            wait_here(&consent_now, &plan, None, limit)
                .await
                .expect_err("the second question is refused"),
        );

        approve();
        let (refusal, ()) = tokio::join!(consent_now.withdrawn(), async {
            tokio::time::sleep(Duration::from_millis(100)).await;
            withdraw(services.db());
        });
        withdrawn(refusal);

        // The address moves while the call waits: the consent was for the former one.
        approve();
        let mut moved = service.form.clone();
        moved.base_url = "https://nowy.example.test".into();
        services
            .save(
                ORG,
                Some(&id),
                service_stamp(&services, &id),
                moved,
                None,
                "admin",
            )
            .unwrap();
        let refusal = consent_now.check().await.unwrap_err();
        assert!(
            refusal.to_string().contains("release_target_mismatch"),
            "{refusal}"
        );
    }

    fn service_stamp(services: &ExternalServices, id: &str) -> i64 {
        services.detail(ORG, id).unwrap().unwrap().updated_at_ms
    }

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
            (
                json!({"service_id": "s", "soap_operation": "Zlec", "path": "/a"}),
                "operation_path",
                "",
            ),
            (
                json!({"service_id": "s", "soap_operation": "Zlec", "wait": "poll", "poll_path": "/a"}),
                "operation_poll",
                "",
            ),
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

    #[test]
    fn an_answer_may_end_a_flow() {
        let answer = &ExternalServiceNodeAdapter::new(Default::default()).output_ports()[0];
        let end = crate::flow_engine::node_adapters::OutputNodeAdapter::new();
        let ways = end.input_ports();
        assert!(ways.iter().any(|way| way.data_type == answer.data_type));
    }

    #[test]
    fn a_value_a_message_may_go_without_is_asked_about_step_by_step() {
        // As flows-builder/service-fields.js writes them.
        let settings = Settings::parse(&json!({"service_id": "s", "query": {
            "wiek": "has(payload.pacjent) && has(payload.pacjent.wiek) ? payload.pacjent.wiek : null",
            "kod": "'kod-badania' in payload ? payload['kod-badania'] : null"}}))
        .unwrap();
        let query = |payload: Value| {
            let message = FlowEnvelope::with_payload(FlowValue::Json(payload));
            let scope = ExprScope {
                vars: &message.variables,
                payload: &message.payload,
                artifacts: &message.artifacts,
                meta: &message.meta,
                extras: &[],
            };
            fill(&settings, &scope).unwrap().query
        };
        let filled = |name: &str, value: &str| (name.to_string(), value.to_string());
        assert_eq!(
            query(json!({"pacjent": {"wiek": 7}, "kod-badania": "MORF"})),
            [filled("kod", "MORF"), filled("wiek", "7")]
        );
        for payload in [
            json!({}),
            json!({"pacjent": {}}),
            json!({"pacjent": null, "kod-badania": null}),
        ] {
            assert!(query(payload.clone()).is_empty(), "{payload}");
        }
    }

    #[test]
    fn a_json_text_has_fields_and_a_plain_text_is_no_answer_for_them() {
        let settings = Settings::parse(&json!({"service_id": "s", "path": "/pacjenci/{id}",
            "path_params": {"id": "payload.numer"}}))
        .unwrap();
        let path = |text: &str| {
            let message = FlowEnvelope::with_payload(FlowValue::Text(text.into()));
            let payload = document(&message.payload);
            let scope = ExprScope {
                vars: &message.variables,
                payload: &payload,
                artifacts: &message.artifacts,
                meta: &message.meta,
                extras: &[],
            };
            fill(&settings, &scope).map(|filled| filled.path)
        };
        let seven = [("id".to_string(), "7".to_string())];
        assert_eq!(path(r#" { "numer": "7" }"#).unwrap(), seven);
        for text in ["7", "{ numer", r#"{ "nr": "7" }"#] {
            assert!(path(text).is_err(), "{text} asks about nobody");
        }
    }
}
