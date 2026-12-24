// ===== File: flow_engine/node_adapters/send_email.rs - block "send_email": tells people by e-mail =====
//
// The letter is left in the queue of the node (`services::mail::outbox`) and the message
// goes on as it came: a flow does not wait for a mail server, and one that is away for an
// hour loses no letter.
//
// `{payload.wynik}` in the addresses, the subject or the text is a value of the message.
// Braces around anything else stay as they are, so a text may hold JSON.
//
// An author writes only to the domains the administrator chose beside the mail server.
// What was anonymized for another destination does not leave in a letter.

use std::sync::LazyLock;

use anyhow::{anyhow, Result};
use async_trait::async_trait;
use regex::Regex;
use rusqlite::OptionalExtension;
use serde::Deserialize;
use serde_json::{json, Value};

use super::data_protection::authorize_delivery;
use super::external_service::document;
use super::settings::{require, SettingsError};
use crate::db::DbPool;
use crate::flow_engine::dispatcher::FlowOrigin;
use crate::flow_engine::dispatchers::SafeFailure;
use crate::flow_engine::envelope::{FlowEnvelope, NodeInput};
use crate::flow_engine::expr::{evaluate, ExprScope};
use crate::flow_engine::node_adapter::{ExecutionContext, NodeAdapter, PortSpec};
use crate::flow_engine::types::{FlowDataType, FlowNode};
use crate::services::mail::{self, outbox, Server};
use crate::services::org::DEFAULT_ORG_ID;

pub const NODE_TYPE: &str = "send_email";
/// How many letters the block left, for the blocks after it.
const LEFT_META: &str = "emails_left";
/// More is a mailing list, which has a server of its own.
const MOST_PEOPLE: usize = 50;
const TEXT_MAX: usize = 256 * 1024;

/// The block's configuration, as the editor stores it.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
struct Settings {
    /// Addresses with a comma between them.
    to: String,
    subject: String,
    text: String,
}

/// `{payload.osoba.email}`, `{vars.numer}`, `{payload.wyniki[0]['kod-badania']}`.
static FIELD: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"\{((?:payload|vars|meta|artifacts)(?:\.[A-Za-z_][A-Za-z0-9_]*|\[[0-9]+\]|\['[^'\\]+'\])*)\}",
    )
    .expect("a constant pattern")
});

fn addresses(list: &str) -> impl Iterator<Item = &str> {
    list.split([',', ';', '\n'])
        .map(str::trim)
        .filter(|one| !one.is_empty())
}

/// Refuses at save what no message could make work. `server`: where the letters would go
/// now; without one only the settings themselves are looked at.
pub fn check_settings(config: &Value, server: Option<&Server>) -> Result<(), SettingsError> {
    let settings: Settings = serde_json::from_value(config.clone())
        .map_err(|e| SettingsError::new("value", format!("a setting has a wrong value: {e}")))?;
    require(
        addresses(&settings.to).next().is_some(),
        "to_empty",
        "enter whom to write to",
    )?;
    require(
        !settings.subject.trim().is_empty(),
        "subject_empty",
        "enter the subject",
    )?;
    require(
        !settings.text.trim().is_empty(),
        "text_empty",
        "enter the text",
    )?;
    for address in addresses(&settings.to).filter(|one| !FIELD.is_match(one)) {
        if !mail::is_address(address) {
            let says = format!("\"{address}\" is no e-mail address");
            return Err(SettingsError::about(address, "address", says));
        }
        if server.is_some_and(|server| !server.may_flows_write_to(address)) {
            let says = format!("the administrator does not let flows write to {address}");
            return Err(SettingsError::about(address, "domain", says));
        }
    }
    Ok(())
}

/// Why no letter was left. `name` is a name of the author's or a domain, never a value of
/// the message: the reason stays in the log.
fn refusal(code: &str, name: &str, says: &str) -> anyhow::Error {
    let reason = format!("{NODE_TYPE}.{code} [{}]: {says}", json!(name));
    SafeFailure::new(reason.clone(), reason).into()
}

/// A value the way it stands in a letter.
fn as_text(value: Value) -> String {
    match value {
        Value::Null => String::new(),
        Value::String(text) => text,
        Value::Array(items) if items.iter().all(|one| !one.is_object() && !one.is_array()) => {
            let items: Vec<_> = items.into_iter().map(as_text).collect();
            items.join(", ")
        }
        other if other.is_object() || other.is_array() => format!("{other:#}"),
        other => other.to_string(),
    }
}

fn filled(text: &str, scope: &ExprScope) -> Result<String> {
    let mut out = String::with_capacity(text.len());
    let mut from = 0;
    for found in FIELD.captures_iter(text) {
        let (whole, name) = (found.get(0).expect("the match"), &found[1]);
        let value = evaluate(name, scope, None)
            .map_err(|_| refusal("field", name, "the message has no such field"))?;
        out.push_str(&text[from..whole.start()]);
        out.push_str(&as_text(value));
        from = whole.end();
    }
    out.push_str(&text[from..]);
    Ok(out)
}

struct Letter {
    to: Vec<String>,
    subject: String,
    text: String,
    /// Whether anything in it is from the message.
    has_content: bool,
}

fn letter(settings: &Settings, envelope: &FlowEnvelope) -> Result<Letter> {
    let payload = document(&envelope.payload);
    let scope = ExprScope {
        vars: &envelope.variables,
        payload: &payload,
        artifacts: &envelope.artifacts,
        meta: &envelope.meta,
        extras: &[],
    };
    let mut to: Vec<String> = Vec::new();
    for address in addresses(&filled(&settings.to, &scope)?) {
        if !mail::is_address(address) {
            return Err(refusal("address", "", "a value is no e-mail address"));
        }
        if !to.iter().any(|known| known.eq_ignore_ascii_case(address)) {
            to.push(address.to_string());
        }
    }
    if to.is_empty() {
        return Err(refusal(
            "nobody",
            "",
            "the message names nobody to write to",
        ));
    }
    if to.len() > MOST_PEOPLE {
        let says = format!("more than {MOST_PEOPLE} addresses");
        return Err(refusal("people", &MOST_PEOPLE.to_string(), &says));
    }
    let text = filled(&settings.text, &scope)?;
    if text.len() > TEXT_MAX {
        return Err(refusal("text_long", "", "the text is longer than 256 KB"));
    }
    let subject = filled(&settings.subject, &scope)?;
    let parts = [&settings.to, &settings.subject, &settings.text];
    Ok(Letter {
        to,
        subject,
        text,
        has_content: parts.iter().any(|part| FIELD.is_match(part)),
    })
}

/// Where a run is known from.
enum Run {
    Flow(i64),
    /// A step of a process, by the id of its case.
    Process(String),
    Other,
}

impl Run {
    fn of(ctx: &ExecutionContext) -> Self {
        // A step of a loop has no row of its own.
        let row = Some(ctx.execution_id).filter(|id| *id > 0);
        match (ctx.origin, row.or(ctx.parent_execution_id)) {
            (FlowOrigin::Process, _) => {
                Self::Process(ctx.correlation_id.clone().unwrap_or_default())
            }
            (_, Some(id)) => Self::Flow(id),
            _ => Self::Other,
        }
    }

    /// The name of the flow or the process, for the log; empty when it has none.
    fn name(&self, db: &DbPool) -> Result<String> {
        let conn = db.read()?;
        let name = |sql: &str, id: &dyn rusqlite::ToSql| {
            conn.query_row(sql, [id], |row| row.get(0)).optional()
        };
        let found: Option<String> = match self {
            Self::Flow(id) => name(
                "SELECT f.name FROM flow_executions e JOIN flows f ON f.id = e.flow_id \
                 WHERE e.id = ?1",
                id,
            )?,
            Self::Process(id) => name(
                "SELECT d.name FROM bpmn_instances i \
                 JOIN bpmn_definitions d ON d.definition_id = i.definition_id \
                 WHERE i.instance_id = ?1",
                id,
            )?,
            Self::Other => None,
        };
        Ok(found.unwrap_or_default())
    }
}

/// Leaves the letter with the node.
fn leave(db: &DbPool, letter: &Letter, run: &Run) -> Result<()> {
    let server = mail::server(db)?
        .ok_or_else(|| refusal("no_server", "", "no mail server is set for this program"))?;
    for address in &letter.to {
        if !server.may_flows_write_to(address) {
            let domain = address.rsplit('@').next().unwrap_or_default();
            let says = "the administrator does not let flows write there";
            return Err(refusal("domain", domain, says));
        }
    }
    let letters = outbox::Letters {
        to: &letter.to,
        subject: &letter.subject,
        text: &letter.text,
        origin: &run.name(db)?,
    };
    match outbox::leave(db, &letters, chrono::Utc::now().timestamp_millis())? {
        true => Ok(()),
        false => Err(refusal("full", "", "too many letters wait to be sent")),
    }
}

pub struct SendEmailNodeAdapter;

#[async_trait]
impl NodeAdapter for SendEmailNodeAdapter {
    fn node_type(&self) -> &str {
        NODE_TYPE
    }

    fn input_ports(&self) -> Vec<PortSpec> {
        vec![PortSpec::new("in", FlowDataType::Any)]
    }

    fn output_ports(&self) -> Vec<PortSpec> {
        vec![PortSpec::new("full", FlowDataType::Any)]
    }

    async fn execute(
        &self,
        node: &FlowNode,
        inputs: &[NodeInput],
        ctx: &ExecutionContext,
    ) -> Result<FlowEnvelope> {
        let input = inputs
            .first()
            .ok_or_else(|| anyhow!("send_email node requires exactly 1 input edge"))?;
        let settings: Settings = serde_json::from_value(node.config.clone())
            .map_err(|e| refusal("settings", "", &format!("a setting has a wrong value: {e}")))?;
        let letter = letter(&settings, &input.envelope)?;
        if letter.has_content {
            let org = ctx.org_id.as_deref().unwrap_or(DEFAULT_ORG_ID);
            authorize_delivery(ctx, org, "email", "", "").await?;
        }
        let (db, _) = ctx
            .evidence
            .clone()
            .ok_or_else(|| anyhow!("send_email: this run has no database"))?;
        let (people, run) = (letter.to.len(), Run::of(ctx));
        tokio::task::spawn_blocking(move || leave(&db, &letter, &run)).await??;
        let mut out = (*input.envelope).clone();
        out.meta.insert(LEFT_META.into(), json!(people));
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::sync::Arc;

    use super::*;
    use crate::db::repository;
    use crate::flow_engine::envelope::FlowValue;
    use crate::flow_engine::node_adapter::test_support::stub_ctx;
    use crate::flow_engine::node_adapters::data_protection::Release;
    use crate::services::mail::{Protection, SERVER_KEY};

    fn server() -> Server {
        Server {
            host: "poczta.szpital.pl".into(),
            port: 587,
            protection: Protection::StartTls,
            login: String::new(),
            from: "tentaflow@szpital.pl".into(),
            authority: String::new(),
            flows_to: vec!["szpital.pl".into()],
        }
    }

    /// A database with a mail server, and a run in it.
    fn run() -> (DbPool, ExecutionContext) {
        let db = crate::db::init(Path::new(":memory:")).unwrap();
        let text = serde_json::to_string(&server()).unwrap();
        repository::set_setting(&db, SERVER_KEY, &text).unwrap();
        let mut ctx = stub_ctx();
        ctx.evidence = Some((db.clone(), "node".into()));
        (db, ctx)
    }

    async fn sent(
        ctx: &ExecutionContext,
        config: Value,
        payload: FlowValue,
    ) -> Result<FlowEnvelope> {
        let node = FlowNode {
            id: "m1".into(),
            node_type: NODE_TYPE.into(),
            config,
            position: None,
            label: None,
            region: None,
        };
        let input = NodeInput {
            from_node_id: "t1".into(),
            from_port: "text".into(),
            envelope: Arc::new(FlowEnvelope::with_payload(payload)),
        };
        SendEmailNodeAdapter.execute(&node, &[input], ctx).await
    }

    fn left(db: &DbPool) -> Vec<(String, String, String)> {
        let conn = db.read().unwrap();
        let sql = "SELECT recipient, subject, text FROM mail_outbox ORDER BY id";
        let mut stmt = conn.prepare(sql).unwrap();
        let rows = stmt.query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)));
        rows.unwrap().collect::<rusqlite::Result<_>>().unwrap()
    }

    fn finding() -> Value {
        json!({
            "to": "{payload.lekarz.email}; anna@szpital.pl, ANNA@szpital.pl",
            "subject": "Analiza {payload.numer} gotowa",
            "text": "Wynik: {payload.wynik}\nUwagi: {payload.uwagi}\nKody: {payload.kody}\n\
                     Wzór: {\"numer\": 1}",
        })
    }

    #[tokio::test]
    async fn the_values_of_the_message_stand_in_the_letter_and_the_message_goes_on() {
        let (db, ctx) = run();
        let message = json!({
            "numer": 7,
            "lekarz": { "email": "jan@szpital.pl" },
            "wynik": "bez zmian {payload.numer}",
            "uwagi": null,
            "kody": ["A1", "B2"],
        });
        // A document somebody typed, or a model wrote, has its fields too.
        for payload in [
            FlowValue::Json(message.clone()),
            FlowValue::Text(message.to_string()),
        ] {
            let out = sent(&ctx, finding(), payload.clone()).await.unwrap();
            assert_eq!(out.payload, payload);
            assert_eq!(out.meta[LEFT_META], json!(2));
        }
        let left = left(&db);
        let people: Vec<_> = left.iter().map(|(to, ..)| to.as_str()).collect();
        assert_eq!(people[..2], ["jan@szpital.pl", "anna@szpital.pl"]);
        assert_eq!(left.len(), 4);
        for (_, subject, text) in left {
            assert_eq!(subject, "Analiza 7 gotowa");
            assert_eq!(
                text,
                "Wynik: bez zmian {payload.numer}\nUwagi: \nKody: A1, B2\nWzór: {\"numer\": 1}"
            );
        }
    }

    #[tokio::test]
    async fn what_stops_a_letter_is_said_without_the_values_of_the_message() {
        let (db, ctx) = run();
        let message = |email: &str| {
            FlowValue::Json(json!({
                "numer": 7, "lekarz": { "email": email }, "wynik": "", "uwagi": "", "kody": [],
            }))
        };
        let refused = |answer: Result<FlowEnvelope>| {
            let error = answer.unwrap_err();
            let failure = error.downcast_ref::<SafeFailure>().unwrap();
            failure.reason().to_string()
        };
        let said = refused(sent(&ctx, finding(), message("Jan Testowy")).await);
        assert!(said.starts_with("send_email.address [\"\"]"), "{said}");
        let said = refused(sent(&ctx, finding(), message("jan@obcy.pl")).await);
        assert!(
            said.starts_with("send_email.domain [\"obcy.pl\"]"),
            "{said}"
        );
        let said = refused(sent(&ctx, finding(), FlowValue::Json(json!({}))).await);
        assert!(
            said.starts_with("send_email.field [\"payload.lekarz.email\"]"),
            "{said}"
        );
        let to_nobody = json!({ "to": "{payload.kto}", "subject": "a", "text": "b" });
        let nobody = FlowValue::Json(json!({ "kto": null }));
        let said = refused(sent(&ctx, to_nobody, nobody).await);
        assert!(said.starts_with("send_email.nobody"), "{said}");

        repository::set_setting(&db, SERVER_KEY, "").unwrap();
        let said = refused(sent(&ctx, finding(), message("jan@szpital.pl")).await);
        assert!(said.starts_with("send_email.no_server"), "{said}");
        assert!(left(&db).is_empty());
    }

    #[tokio::test]
    async fn anonymized_content_does_not_leave_in_a_letter_but_the_news_does() {
        let (db, mut ctx) = run();
        ctx.releases.insert(Release {
            org: DEFAULT_ORG_ID.into(),
            destination: "bus".into(),
            scope: "b".into(),
            target: "t".into(),
            revision: 1,
        });
        let text = || FlowValue::Text("treść".into());
        let with =
            |text: &str| json!({ "to": "jan@szpital.pl", "subject": "Gotowe", "text": text });
        assert!(sent(&ctx, with("{payload}"), text()).await.is_err());
        assert!(left(&db).is_empty());
        sent(&ctx, with("Zajrzyj do programu."), text())
            .await
            .unwrap();
        assert_eq!(left(&db).len(), 1);
    }

    #[test]
    fn settings_no_message_could_satisfy_are_refused_at_save() {
        let check = |to: &str, subject: &str, text: &str, server: Option<&Server>| {
            let config = json!({ "to": to, "subject": subject, "text": text });
            check_settings(&config, server).map_err(|e| (e.code, e.name))
        };
        let here = server();
        let ok = "anna@szpital.pl, {payload.email}";
        assert_eq!(check(ok, "a", "b", Some(&here)), Ok(()));
        assert_eq!(
            check(" , ", "a", "b", None),
            Err(("to_empty", String::new()))
        );
        assert_eq!(
            check(ok, " ", "b", None),
            Err(("subject_empty", String::new()))
        );
        assert_eq!(check(ok, "a", "", None), Err(("text_empty", String::new())));
        assert_eq!(
            check("anna", "a", "b", None),
            Err(("address", "anna".into()))
        );
        let elsewhere = "anna@obcy.pl";
        assert_eq!(check(elsewhere, "a", "b", None), Ok(()));
        assert_eq!(
            check(elsewhere, "a", "b", Some(&here)),
            Err(("domain", elsewhere.into()))
        );
    }

    #[test]
    fn a_letter_is_known_by_the_flow_it_is_from() {
        let (db, mut ctx) = run();
        assert_eq!(Run::of(&ctx).name(&db).unwrap(), "");
        let conn = db.write().unwrap();
        let flow: String = conn
            .query_row("SELECT id FROM flows LIMIT 1", [], |row| row.get(0))
            .unwrap();
        conn.execute(
            "UPDATE flows SET name = 'Opisy badań' WHERE id = ?1",
            [&flow],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO flow_executions(flow_id, status) VALUES (?1, 'running')",
            [&flow],
        )
        .unwrap();
        ctx.parent_execution_id = Some(conn.last_insert_rowid());
        drop(conn);
        assert_eq!(Run::of(&ctx).name(&db).unwrap(), "Opisy badań");
    }
}
