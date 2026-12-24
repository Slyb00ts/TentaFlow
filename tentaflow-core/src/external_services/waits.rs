// ===== File: external_services/waits.rs - results a service gives later: asked for, or sent to a one-time address =====
//
// Both ways serve two kinds of run. A flow waits in memory, for as long as it
// runs. A process step waits in `external_waits`: the step hands the wait over
// (`Hold`), gives its worker back, and the process worker picks the result up,
// also after a restart.
//
// The callback address holds nothing but a random token. Only its hash is kept,
// it works once and ends with the wait. The token never goes to a log.

use std::sync::Arc;
use std::time::Duration;

use anyhow::Result;
use base64::Engine as _;
use dashmap::DashMap;
use reqwest::header::HeaderMap;
use reqwest::Method;
use rusqlite::{params, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use tentaflow_soap::read::MESSAGE;
use tokio::sync::oneshot;

use super::client::{self, Answer, Call, Fault};
use super::{ExternalServices, Service};
use crate::db::{repository, DbPool};

/// Address of a callback, followed by the token.
pub const CALLBACK_PATH: &str = "/v1/callbacks/";
pub const MAX_CALLBACK_BODY: usize = 1024 * 1024;
const TOKEN_BYTES: usize = 32;
pub const NO_CALLBACK_ADDRESS: &str = "external_service.no_callback_address: this installation has \
     no address the service could answer to; an administrator enters it in the settings of the external service";

pub struct CallbackToken {
    pub token: String,
    pub hash: String,
}

impl CallbackToken {
    pub fn new() -> Self {
        let mut bytes = [0u8; TOKEN_BYTES];
        getrandom::fill(&mut bytes).expect("OS random generator");
        let token = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes);
        Self {
            hash: hash(&token),
            token,
        }
    }
}

fn hash(token: &str) -> String {
    hex::encode(Sha256::digest(token.as_bytes()))
}

/// Flows waiting in memory, by the hash of their token.
#[derive(Default)]
pub struct Callbacks {
    open: Arc<DashMap<String, oneshot::Sender<Value>>>,
}

/// A flow that waits for its callback. The address stops working when this is
/// dropped, however the run ends.
pub struct Listening {
    hash: String,
    open: Arc<DashMap<String, oneshot::Sender<Value>>>,
    pub answer: oneshot::Receiver<Value>,
}

impl Drop for Listening {
    fn drop(&mut self) {
        self.open.remove(&self.hash);
    }
}

impl Callbacks {
    pub fn listen(&self, token: &CallbackToken) -> Listening {
        let (sender, answer) = oneshot::channel();
        self.open.insert(token.hash.clone(), sender);
        Listening {
            hash: token.hash.clone(),
            open: self.open.clone(),
            answer,
        }
    }
}

/// What a process step learned from the call it made.
pub enum Handover {
    /// The service answered, or it is certain that it did not take the call.
    Finished(Outcome, Option<u16>),
    /// The service took the job; the process store waits for its result.
    Waiting(Plan),
    /// The call may or may not have been made.
    Unclear,
}

/// Where the block of a process step puts what it learned, instead of only
/// "done" or "failed". The block finds it by the request id of the run, which no
/// block can choose.
#[derive(Default)]
pub struct Hold {
    pub callback_url: Option<String>,
    /// The number of a SOAP question, by which the step knows its answer.
    pub message_id: Option<String>,
    told: parking_lot::Mutex<Option<Handover>>,
}

impl Hold {
    pub fn new(callback_url: Option<String>, message_id: Option<String>) -> Self {
        Self {
            callback_url,
            message_id,
            ..Default::default()
        }
    }

    pub fn tell(&self, handover: Handover) {
        *self.told.lock() = Some(handover);
    }

    pub fn take(&self) -> Option<Handover> {
        self.told.lock().take()
    }
}

#[derive(Default)]
pub struct Holds {
    held: Arc<DashMap<String, Arc<Hold>>>,
}

pub struct Held {
    request_id: String,
    pub hold: Arc<Hold>,
    held: Arc<DashMap<String, Arc<Hold>>>,
}

impl Drop for Held {
    fn drop(&mut self) {
        self.held.remove(&self.request_id);
    }
}

impl Holds {
    pub fn hold(&self, request_id: &str, hold: Hold) -> Held {
        let hold = Arc::new(hold);
        self.held.insert(request_id.to_string(), hold.clone());
        Held {
            request_id: request_id.to_string(),
            hold,
            held: self.held.clone(),
        }
    }

    pub fn of(&self, request_id: &str) -> Option<Arc<Hold>> {
        self.held.get(request_id).map(|hold| hold.clone())
    }
}

/// How the result of a started job is obtained.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Plan {
    Poll(PollPlan),
    Callback,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PollPlan {
    /// Below the base address, with its values already filled in.
    pub path: String,
    pub every_secs: u64,
    pub timeout_secs: u64,
    /// The field of the answer that says how the job stands.
    pub field: String,
    pub done: Vec<String>,
    pub failed: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum Outcome {
    Done {
        body: Value,
    },
    /// `code` and `message` are safe to show; `body` is what the service said.
    Failed {
        code: String,
        message: String,
        #[serde(default)]
        status: Option<u16>,
        #[serde(default)]
        body: Value,
    },
}

impl Outcome {
    /// What the next step reads, and the reason ([`super::reason`]) when the
    /// call failed.
    pub fn into_payload(self, status: Option<u16>) -> (Value, Option<String>) {
        match self {
            Outcome::Done { body } => (body, None),
            Outcome::Failed {
                code,
                message,
                status: failed_with,
                body,
            } => {
                let status = failed_with.or(status);
                let payload =
                    json!({ "error": code, "message": message, "status": status, "body": body });
                let code = match status {
                    Some(status) if code == "status" => format!("status_{status}"),
                    _ => code,
                };
                (payload, Some(super::reason(&code, &message)))
            }
        }
    }

    pub fn too_late() -> Self {
        Outcome::Failed {
            code: "wait_limit".into(),
            message: "the service did not give its result within the waiting limit".into(),
            status: None,
            body: Value::Null,
        }
    }
}

/// Asks once. `None` means the job is not finished yet, or the service could not
/// say: only the waiting limit ends a wait over a broken connection.
pub async fn poll(
    services: &ExternalServices,
    service: &Service,
    plan: &PollPlan,
) -> Option<Outcome> {
    let url = match client::join(&service.form.base_url, &plan.path, &[]) {
        Ok(url) => url,
        Err(fault) => return Some(fault_outcome(fault)),
    };
    let call = Call {
        method: Method::GET,
        url,
        headers: HeaderMap::new(),
        body: None,
        timeout: Duration::from_secs(plan.timeout_secs),
    };
    let answer = match services.call(service, &call).await {
        Ok(answer) => answer,
        Err(error) if matches!(error.fault, Fault::Path | Fault::Redirect | Fault::TooLarge) => {
            return Some(fault_outcome(error.fault));
        }
        Err(error) => {
            tracing::warn!(service = %service.id, fault = error.fault.code(), "external service: the result could not be checked, trying again later");
            return None;
        }
    };
    let status = answer.status.as_u16();
    if status >= 500 || matches!(status, 401 | 403 | 408 | 425 | 429) {
        return None;
    }
    let body = answer_value(&answer);
    if status >= 400 {
        return Some(status_outcome(status, body));
    }
    let state = match field(&body, &plan.field) {
        Some(Value::String(text)) => text.trim().to_string(),
        Some(value) => value.to_string(),
        None => return None,
    };
    let is_one_of = |names: &[String]| names.iter().any(|name| name.eq_ignore_ascii_case(&state));
    if is_one_of(&plan.done) {
        Some(Outcome::Done { body })
    } else if is_one_of(&plan.failed) {
        Some(Outcome::Failed {
            code: "job_failed".into(),
            message: "the service reported that the job failed".into(),
            status: Some(status),
            body,
        })
    } else {
        None
    }
}

pub fn fault_outcome(fault: Fault) -> Outcome {
    Outcome::Failed {
        code: fault.code().into(),
        message: fault.explain().into(),
        status: None,
        body: Value::Null,
    }
}

pub fn status_outcome(status: u16, body: Value) -> Outcome {
    let message = match status {
        401 | 403 => Fault::Login.explain().to_string(),
        404 => {
            "the service has nothing at this address (404); check the path of the call".to_string()
        }
        429 => "the service refused the call because there were too many of them (429)".to_string(),
        _ => format!("the service answered with an error ({status})"),
    };
    Outcome::Failed {
        code: "status".into(),
        message,
        status: Some(status),
        body,
    }
}

/// A field by its dotted name.
pub fn field<'a>(value: &'a Value, path: &str) -> Option<&'a Value> {
    path.split('.').try_fold(value, |value, name| match value {
        Value::Array(items) => items.get(name.parse::<usize>().ok()?),
        other => other.get(name),
    })
}

pub fn answer_value(answer: &Answer) -> Value {
    value_of(&answer.body, &answer.content_type)
}

/// A body as the flow sees it: JSON as it is, text under `text`, anything else
/// only by its size. XML says itself how it is written, so it is a text in
/// every encoding.
fn value_of(body: &[u8], content_type: &str) -> Value {
    if body.iter().all(u8::is_ascii_whitespace) {
        return json!({});
    }
    let xml = || {
        let kind = content_type.to_ascii_lowercase();
        let charset = client::charset(content_type);
        let text = tentaflow_soap::read::decode(body, charset, &MESSAGE).ok();
        text.filter(|_| kind.contains("xml"))
    };
    match (serde_json::from_slice(body), std::str::from_utf8(body)) {
        (Ok(value), _) => value,
        (_, Ok(text)) => json!({ "text": text }),
        _ => match xml() {
            Some(text) => json!({ "text": text }),
            None => json!({ "size_bytes": body.len(), "content_type": content_type }),
        },
    }
}

// ----- the waits of process steps -----

pub struct NewWait<'a> {
    pub invocation_id: &'a str,
    pub job_id: &'a str,
    pub attempt: u32,
    pub org_id: &'a str,
    pub service_id: &'a str,
    pub callback_token_hash: Option<&'a str>,
    pub deadline_at_ms: i64,
}

/// Recorded before the call is made, and before the step's dispatch boundary: a
/// callback may arrive before the service has even answered the call.
pub fn open_wait(db: &DbPool, wait: &NewWait<'_>, now_ms: i64) -> Result<()> {
    let kind = if wait.callback_token_hash.is_some() {
        "callback"
    } else {
        "poll"
    };
    db.write()?.execute(
        // A row of an earlier attempt is over: the attempt that asks holds the job.
        "INSERT OR REPLACE INTO external_waits (invocation_id, job_id, attempt, org_id, service_id, \
         kind, state, plan_json, callback_token_hash, next_check_at_ms, deadline_at_ms, \
         created_at_ms, updated_at_ms) VALUES (?1,?2,?3,?4,?5,?6,'starting','null',?7,?8,?8,?9,?9)",
        params![
            wait.invocation_id,
            wait.job_id,
            wait.attempt,
            wait.org_id,
            wait.service_id,
            kind,
            wait.callback_token_hash,
            wait.deadline_at_ms,
            now_ms,
        ],
    )?;
    Ok(())
}

/// The service took the job. A callback that came first stays the answer.
pub fn begin_waiting(db: &DbPool, invocation_id: &str, plan: &Plan, now_ms: i64) -> Result<()> {
    let first_check = match plan {
        Plan::Poll(poll) => Some(now_ms + poll.every_secs as i64 * 1000),
        Plan::Callback => None,
    };
    let changed = db.write()?.execute(
        "UPDATE external_waits SET plan_json=?2, updated_at_ms=?3, \
         next_check_at_ms=CASE state WHEN 'starting' THEN MIN(COALESCE(?4, deadline_at_ms), deadline_at_ms) ELSE next_check_at_ms END, \
         state=CASE state WHEN 'starting' THEN 'waiting' ELSE state END \
         WHERE invocation_id=?1 AND state IN ('starting','answered')",
        params![invocation_id, serde_json::to_string(plan)?, now_ms, first_check],
    )?;
    anyhow::ensure!(changed == 1, "the wait of the process step is gone");
    Ok(())
}

pub fn end_wait(db: &DbPool, invocation_id: &str, now_ms: i64) -> Result<()> {
    db.write()?.execute(
        "UPDATE external_waits SET state='done', callback_token_hash=NULL, answer_json=NULL, \
         updated_at_ms=?2 WHERE invocation_id=?1",
        params![invocation_id, now_ms],
    )?;
    Ok(())
}

/// Ends the waits whose step no longer waits: cancelled, retried or finished.
pub fn end_orphans(db: &DbPool, now_ms: i64) -> Result<usize> {
    const ORPHANS: &str = "state<>'done' AND NOT EXISTS(SELECT 1 FROM bpmn_jobs j \
         JOIN bpmn_service_invocations v ON v.job_id=j.job_id \
         WHERE v.invocation_id=external_waits.invocation_id AND j.status='running' \
         AND j.attempt=external_waits.attempt AND v.phase IN ('prepared','may_have_executed'))";
    let any: bool = db.read()?.query_row(
        &format!("SELECT EXISTS(SELECT 1 FROM external_waits WHERE {ORPHANS})"),
        [],
        |row| row.get(0),
    )?;
    if !any {
        return Ok(0);
    }
    Ok(db.write()?.execute(
        &format!(
            "UPDATE external_waits SET state='done', callback_token_hash=NULL, answer_json=NULL, \
             updated_at_ms=?1 WHERE {ORPHANS}"
        ),
        [now_ms],
    )?)
}

pub struct DueWait {
    pub invocation_id: String,
    pub org_id: String,
    pub service_id: String,
    pub plan: Plan,
    pub deadline_at_ms: i64,
}

/// Waits whose service is to be asked now, or whose limit has passed.
pub fn due(db: &DbPool, now_ms: i64, limit: usize) -> Result<Vec<DueWait>> {
    let conn = db.read()?;
    let mut statement = conn.prepare_cached(
        "SELECT invocation_id, org_id, service_id, plan_json, deadline_at_ms FROM external_waits \
         WHERE state='waiting' AND next_check_at_ms<=?1 ORDER BY next_check_at_ms LIMIT ?2",
    )?;
    let rows = statement
        .query_map(params![now_ms, limit as i64], |row| {
            Ok((
                row.get(0)?,
                row.get(1)?,
                row.get(2)?,
                row.get::<_, String>(3)?,
                row.get(4)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    rows.into_iter()
        .map(
            |(invocation_id, org_id, service_id, plan, deadline_at_ms)| {
                Ok(DueWait {
                    invocation_id,
                    org_id,
                    service_id,
                    plan: serde_json::from_str(&plan)?,
                    deadline_at_ms,
                })
            },
        )
        .collect()
}

/// Looks at one due wait and records what it found.
pub async fn check_due(services: &ExternalServices, wait: DueWait, now_ms: i64) -> Result<()> {
    if wait.deadline_at_ms <= now_ms {
        return record_outcome(
            &services.db,
            &wait.invocation_id,
            &Outcome::too_late(),
            now_ms,
        );
    }
    let Plan::Poll(plan) = &wait.plan else {
        return Ok(());
    };
    // A service switched off or left without its login keeps the wait: an
    // administrator may put it right before the limit.
    let outcome = match services.load(&wait.org_id, &wait.service_id) {
        Ok(service) => poll(services, &service, plan).await,
        Err(super::OpenError::NotFound) => Some(Outcome::Failed {
            code: "service_removed".into(),
            message: "the external service was removed while its result was awaited".into(),
            status: None,
            body: Value::Null,
        }),
        Err(_) => None,
    };
    let now_ms = crate::bus::now_ms();
    match outcome {
        Some(outcome) => record_outcome(&services.db, &wait.invocation_id, &outcome, now_ms),
        None => {
            let next = (now_ms + plan.every_secs as i64 * 1000).min(wait.deadline_at_ms);
            services.db.write()?.execute(
                "UPDATE external_waits SET checks=checks+1, next_check_at_ms=?2, updated_at_ms=?3 \
                 WHERE invocation_id=?1 AND state='waiting'",
                params![wait.invocation_id, next, now_ms],
            )?;
            Ok(())
        }
    }
}

fn record_outcome(db: &DbPool, invocation_id: &str, outcome: &Outcome, now_ms: i64) -> Result<()> {
    db.write()?.execute(
        "UPDATE external_waits SET state='answered', answer_json=?2, callback_token_hash=NULL, \
         checks=checks+1, next_check_at_ms=?3, updated_at_ms=?3 \
         WHERE invocation_id=?1 AND state='waiting'",
        params![invocation_id, serde_json::to_string(outcome)?, now_ms],
    )?;
    Ok(())
}

/// The recorded result of a step whose wait is over.
pub fn outcome_of(db: &DbPool, invocation_id: &str) -> Result<Option<Outcome>> {
    let stored: Option<Option<String>> = db
        .read()?
        .query_row(
            "SELECT answer_json FROM external_waits WHERE invocation_id=?1 AND state='answered'",
            [invocation_id],
            |row| row.get(0),
        )
        .optional()?;
    Ok(stored
        .flatten()
        .map(|text| serde_json::from_str(&text))
        .transpose()?)
}

/// Jobs whose result has arrived, oldest first.
pub fn answered_jobs(db: &DbPool, limit: usize) -> Result<Vec<String>> {
    let conn = db.read()?;
    let mut statement = conn.prepare_cached(
        "SELECT job_id FROM external_waits WHERE state='answered' ORDER BY next_check_at_ms LIMIT ?1",
    )?;
    let jobs = statement
        .query_map([limit as i64], |row| row.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    Ok(jobs)
}

impl ExternalServices {
    /// The address the service sends its result to, or `None` when no address of
    /// this installation is known to work from outside.
    pub fn callback_url(&self, service: &Service, token: &CallbackToken) -> Option<String> {
        let base = if service.form.callback_base_url.is_empty() {
            // The address people sign in through; the fresh-install default
            // names this very machine, which is no address for another system.
            repository::get_setting(&self.db, "oauth_redirect_base_url")
                .ok()
                .flatten()
                .map(|address| address.trim().trim_end_matches('/').to_string())
                .filter(|address| {
                    url::Url::parse(address)
                        .is_ok_and(|url| url.host_str().is_some_and(|host| host != "localhost"))
                })?
        } else {
            service.form.callback_base_url.clone()
        };
        Some(format!("{base}{CALLBACK_PATH}{}", token.token))
    }

    /// Takes a result sent to a callback address. `false` for a token that is
    /// wrong, used or expired alike.
    pub fn accept_callback(&self, token: &str, body: &[u8], content_type: &str) -> Result<bool> {
        let hash = hash(token);
        let value = value_of(body, content_type);
        if let Some((_, waiting)) = self.callbacks.open.remove(&hash) {
            return Ok(waiting.send(value).is_ok());
        }
        let now_ms = crate::bus::now_ms();
        let known: bool = self.db.read()?.query_row(
            "SELECT EXISTS(SELECT 1 FROM external_waits WHERE callback_token_hash=?1)",
            [&hash],
            |row| row.get(0),
        )?;
        if !known {
            return Ok(false);
        }
        let answer = serde_json::to_string(&Outcome::Done { body: value })?;
        let taken = self.db.write()?.execute(
            "UPDATE external_waits SET state='answered', answer_json=?2, callback_token_hash=NULL, \
             next_check_at_ms=?3, updated_at_ms=?3 WHERE callback_token_hash=?1 \
             AND state IN ('starting','waiting') AND deadline_at_ms>?3",
            params![hash, answer, now_ms],
        )?;
        Ok(taken == 1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_callback_token_is_long_and_kept_only_as_a_hash() {
        let (one, other) = (CallbackToken::new(), CallbackToken::new());
        assert_eq!(one.token.len(), 43, "32 random bytes");
        assert_ne!(one.token, other.token);
        assert_ne!(one.hash, one.token);
        let callbacks = Callbacks::default();
        let listening = callbacks.listen(&one);
        assert!(callbacks
            .open
            .iter()
            .all(|entry| !entry.key().contains(&one.token)));
        drop(listening);
        assert!(callbacks.open.is_empty(), "the address ends with the wait");
    }

    #[test]
    fn a_body_is_json_text_or_only_its_size() {
        assert_eq!(value_of(b" ", ""), json!({}));
        assert_eq!(value_of(br#"{"a":1}"#, ""), json!({"a": 1}));
        assert_eq!(
            value_of("wynik ujemny".as_bytes(), "text/plain"),
            json!({"text": "wynik ujemny"})
        );
        assert_eq!(
            value_of(&[0xff, 0xfe, 0x00], "image/png"),
            json!({"size_bytes": 3, "content_type": "image/png"})
        );
        let polish = b"<?xml version='1.0' encoding='iso-8859-2'?><a>\xb6</a>";
        assert_eq!(
            value_of(polish, "text/xml")["text"],
            "<?xml version='1.0' encoding='iso-8859-2'?><a>ś</a>"
        );
        assert_eq!(field(&json!({"a": [{"b": 2}]}), "a.0.b"), Some(&json!(2)));
    }
}
