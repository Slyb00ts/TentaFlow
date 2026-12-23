// ============ File: data_protection.rs - Use the same local privacy checks in a flow without propagating its source envelope. ============

use crate::compliance::{
    governance::{
        attachments::Attachments,
        id,
        jobs::{Lineage, Trace},
        material::{self, Kind, Part},
        policy, Error, Result as PrivacyResult,
    },
    privacy::{
        inspection::{inspect, Grant, Inspection, Vault},
        records::{release, Fields},
    },
};
use crate::db::DbPool;
use crate::error::CoreError;
use crate::flow_engine::{
    dispatcher::CallProvenance,
    envelope::{FlowEnvelope, FlowValue, NodeInput},
    node_adapter::{ExecutionContext, NodeAdapter, PortSpec},
    types::{FlowDataType, FlowNode},
};
use crate::services::runtime::protection::texts_in;
use anyhow::{anyhow, ensure, Result};
use async_trait::async_trait;
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::{BTreeSet, HashSet};
use tentaflow_privacy::Mode;

pub(crate) const NODE_TYPE: &str = "data_protection";
/// The one port that carries content, and only after it was checked.
const PASSED: &str = "full";
const PORT_META: &str = "protection_port";

/// The approved destination a content was anonymized for. It travels beside the
/// content (`FlowEnvelope::releases`) through every block that works on it, so a
/// block that sends the content out can tell whether it may go there. Nothing a
/// client, a flow setting or an addon writes can create one.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Release {
    pub(crate) org: String,
    pub(crate) destination: String,
    pub(crate) scope: String,
    pub(crate) target: String,
    pub(crate) revision: i64,
}

pub(crate) type Releases = BTreeSet<Release>;

/// Refuses to send anonymized content anywhere but to the destination it was
/// approved for, under the profile as it is approved now. Content without a
/// release was never anonymized for a destination, and the rules of the
/// destination itself decide about it.
pub(crate) async fn authorize_delivery(
    ctx: &ExecutionContext,
    org: &str,
    destination: &'static str,
    scope: &str,
    target: &str,
) -> Result<()> {
    if ctx.releases.is_empty() {
        return Ok(());
    }
    let refused = |reason| Err(anyhow::Error::new(CoreError::DataProtection { reason }));
    if ctx.releases.iter().any(|release| {
        release.org != org
            || release.destination != destination
            || release.scope != scope
            || release.target != target
    }) {
        return refused("release_target_mismatch");
    }
    let Some((db, _)) = ctx.evidence.clone() else {
        return refused("evidence_unavailable");
    };
    let (org, scope, target) = (org.to_owned(), scope.to_owned(), target.to_owned());
    let approved = tokio::task::spawn_blocking(move || {
        let conn = db.read().map_err(|_| Error::Unavailable)?;
        policy::release(&conn, &org, destination, &scope, &target)
    })
    .await;
    match approved {
        Ok(Ok(Some((revision, _)))) if ctx.releases.iter().all(|r| r.revision == revision) => {
            Ok(())
        }
        Ok(Ok(_) | Err(Error::Denied)) => refused("release_not_approved"),
        Ok(Err(_)) | Err(_) => refused("evidence_unavailable"),
    }
}

pub struct DataProtection;

#[derive(Deserialize, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum Action {
    Detect,
    Pseudonymize,
    Anonymize,
}

#[derive(Deserialize)]
struct Settings {
    mode: Action,
    #[serde(default)]
    purpose: String,
    #[serde(default)]
    scope: String,
    #[serde(default)]
    target: String,
    #[serde(default)]
    profile: String,
    #[serde(default)]
    ttl_seconds: Option<u64>,
    #[serde(default)]
    private_fields: Vec<String>,
    #[serde(default)]
    public_fields: Vec<String>,
    #[serde(default)]
    format: String,
}

impl Settings {
    fn parse(node: &FlowNode) -> Result<Self> {
        ensure!(
            !crate::flow_engine::io_mapping::has_io_mapping(node),
            "data protection requires a direct payload"
        );
        let s: Self = serde_json::from_value(node.config.clone())
            .map_err(|_| anyhow!("invalid protection settings"))?;
        ensure!(
            matches!(s.format.as_str(), "" | "json" | "text"),
            "invalid format"
        );
        Fields::new(&s.private_fields, &s.public_fields)?;
        if s.mode != Action::Detect {
            ensure!(
                !s.purpose.trim().is_empty() && s.purpose.len() <= 1024,
                "set the purpose of processing"
            );
        }
        match s.mode {
            Action::Pseudonymize => {
                ensure!(
                    !s.target.trim().is_empty() && s.target.len() <= 512,
                    "select the receiving model"
                );
                ensure!(
                    (1..=900).contains(&s.ttl_seconds.unwrap_or(900)),
                    "invalid restoration lifetime"
                );
            }
            Action::Anonymize => {
                ensure!(
                    matches!(s.profile.as_str(), "bus" | "training" | "external_service"),
                    "select an approved release profile"
                );
                ensure!(
                    !s.scope.trim().is_empty() && !s.target.trim().is_empty(),
                    "select the approved destination"
                );
            }
            Action::Detect => {}
        }
        Ok(s)
    }
}

pub(crate) fn validate(node: &FlowNode) -> Result<()> {
    Settings::parse(node).map(drop)
}

struct Work {
    db: DbPool,
    node: String,
    caller: CallProvenance,
    settings: Settings,
    payload: FlowValue,
}

fn profile(
    db: &DbPool,
    org: &str,
    s: &Settings,
) -> PrivacyResult<(i64, tentaflow_protocol::compliance::ReleaseProfile)> {
    let conn = db.read().map_err(|_| Error::Unavailable)?;
    let approved =
        policy::release(&conn, org, &s.profile, &s.scope, &s.target)?.ok_or(Error::Denied)?;
    if approved.1.purpose != s.purpose {
        return Err(Error::Denied);
    }
    Ok(approved)
}

impl Work {
    /// Returns, beside the result, the way back from its markers and the attached files as they
    /// stand in it.
    fn run(self) -> PrivacyResult<(FlowEnvelope, Option<Grant>, Attachments)> {
        let s = self.settings;
        let line: Lineage = self.caller.lineage.ok_or(Error::Denied)?;
        let trace = Trace::resolve(
            &self.db,
            &self.node,
            self.caller.org_id.as_deref(),
            &self.caller.actor,
            self.caller.origin,
            &line,
        )?;
        let mut inputs = line.resolve_inputs(&self.db, &trace)?;
        let mut out = FlowEnvelope::empty();
        let as_json = matches!(self.payload, FlowValue::Json(_));
        let compound = matches!(&self.payload, FlowValue::Json(v) if v.is_object() || v.is_array());
        let raw = match self.payload {
            FlowValue::Text(v) => v,
            FlowValue::Json(v) => serde_json::to_string(&v)?,
            _ => return Err(Error::Review("unsupported_payload")),
        };
        let approved = (s.mode == Action::Anonymize)
            .then(|| profile(&self.db, &trace.org, &s))
            .transpose()?;
        let mut vault = (s.mode == Action::Pseudonymize)
            .then(|| Vault::new(&trace))
            .transpose()?;
        let operation = match s.mode {
            Action::Detect => "detect",
            Action::Pseudonymize => "pseudonymize",
            Action::Anonymize => "anonymize",
        };
        // The format its author chose makes a text a record. Without it a lone text is something
        // a person said, also when it travels as a JSON string.
        let record = compound
            || match &approved {
                Some((_, rule)) => rule.format != "text",
                None => s.format == "json",
            };
        // The version stays with this check. In the lineage of the run it would pass for the
        // source of every later call, whatever that call is given.
        let mut handed = material::bind(
            &self.db,
            &trace,
            &line,
            record.then(|| Part::text(&raw)).into_iter().collect(),
        )?;
        let mut files = if line.files.is_empty() {
            Attachments::default()
        } else {
            line.files.held(&texts_in(&raw))
        };
        handed.extend(material::attached(&self.db, &trace, &files)?);
        inputs.extend(handed.iter().map(|set| set.input.clone()));
        let protect = |batch: &mut Inspection<'_>| {
            if let Some((_, rule)) = &approved {
                if as_json && rule.format == "text" {
                    return Err(Error::Review("schema_mismatch"));
                }
                return release(batch, rule, &raw);
            }
            let mode = if s.mode == Action::Pseudonymize {
                Mode::Pseudonymize
            } else {
                Mode::Anonymize
            };
            if as_json || s.format == "json" {
                return Fields::new(&s.private_fields, &s.public_fields)?.apply(
                    batch,
                    &raw,
                    mode,
                    vault.as_mut(),
                    None,
                );
            }
            if !s.private_fields.is_empty() || !s.public_fields.is_empty() {
                return Err(Error::Review("schema_mismatch"));
            }
            let mut text = raw;
            batch.text(&mut text, mode, vault.as_mut())?;
            Ok(text)
        };
        let mut found = Default::default();
        let inspection = inspect(&self.db, &trace, None, operation, &inputs, |batch| {
            batch.attach(std::mem::take(&mut files));
            let result = if record {
                batch.element(Kind::Text, protect)
            } else {
                protect(batch)
            };
            found = std::mem::take(&mut batch.handed);
            files = std::mem::take(&mut batch.files);
            result.map(|text| (text, batch.counts.clone()))
        });
        // A refused record was read as well, so its version gets a decision before the refusal
        // leaves this block.
        material::assess(&self.db, &trace, &handed, found, &inspection)?;
        let ((protected, counts), categories) = inspection?;
        let mut summary = json!({
            "task_id":trace.task_id,"mode":operation,"detected":!categories.is_empty(),"counts":counts,
            "detector":tentaflow_privacy::REVISION,"profile":tentaflow_privacy::PROFILE
        });
        if let Some((revision, rule)) = approved {
            if profile(&self.db, &trace.org, &s)?.0 != revision {
                return Err(Error::Conflict);
            }
            summary["authorization"] = json!({"revision":revision,"destination":rule.destination,
                "scope":rule.scope,"target":rule.target,"purpose":rule.purpose,"recipient":rule.recipient});
            out.releases.insert(Release {
                org: trace.org.clone(),
                destination: rule.destination,
                scope: rule.scope,
                target: rule.target,
                revision,
            });
        }
        let grant = vault
            .map(|v| v.grant(s.target, s.ttl_seconds.unwrap_or(900)))
            .transpose()?;
        if let Some(g) = &grant {
            summary["reference"] = json!(g.reference);
        }
        out.payload = if s.mode == Action::Detect {
            FlowValue::Json(summary.clone())
        } else if as_json {
            FlowValue::Json(serde_json::from_str(&protected)?)
        } else {
            FlowValue::Text(protected)
        };
        out.meta.insert("protection".into(), summary);
        out.meta.insert(PORT_META.into(), json!(PASSED));
        Ok((out, grant, files))
    }
}

/// Why this block gave its input back, and the port an author may handle that on.
/// It travels as an error, so a path that knows nothing about ports stops the run
/// instead of handing the case to whatever comes next.
#[derive(Debug)]
pub(crate) struct Refusal {
    pub(crate) port: &'static str,
    reason: &'static str,
}

impl Refusal {
    fn error(port: &'static str, reason: &'static str) -> anyhow::Error {
        anyhow::Error::new(CoreError::DataProtection { reason }).context(Self { port, reason })
    }

    /// What the branch wired to the port receives: a number and a reason code,
    /// nothing of the input.
    pub(crate) fn case(&self) -> FlowEnvelope {
        let mut out = FlowEnvelope::empty();
        out.payload = FlowValue::Json(json!({"case_id":id(),"reason":self.reason}));
        out.meta.insert(PORT_META.into(), json!(self.port));
        out
    }
}

impl std::fmt::Display for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "data protection gave the input back ({})", self.port)
    }
}

/// The port a data protection block produced `out` on.
pub(crate) fn port(out: &FlowEnvelope) -> &str {
    out.meta
        .get(PORT_META)
        .and_then(Value::as_str)
        .unwrap_or("blocked")
}

/// Whether `out`, produced by a data protection block, is a refusal its author handles.
pub(crate) fn is_refused(out: &FlowEnvelope) -> bool {
    port(out) != PASSED
}

#[async_trait]
impl NodeAdapter for DataProtection {
    fn node_type(&self) -> &str {
        NODE_TYPE
    }
    fn input_ports(&self) -> Vec<PortSpec> {
        vec![PortSpec::new("in", FlowDataType::Any)]
    }
    fn output_ports(&self) -> Vec<PortSpec> {
        vec![
            PortSpec::new(PASSED, FlowDataType::Any),
            PortSpec::new("review", FlowDataType::Json),
            PortSpec::new("blocked", FlowDataType::Json),
        ]
    }
    fn active_output_ports(&self, _: &FlowNode, out: &FlowEnvelope) -> Option<HashSet<String>> {
        Some(HashSet::from([port(out).to_owned()]))
    }
    async fn execute(
        &self,
        node: &FlowNode,
        inputs: &[NodeInput],
        ctx: &ExecutionContext,
    ) -> Result<FlowEnvelope> {
        let [input] = inputs else {
            return Err(Refusal::error("blocked", "one_input_required"));
        };
        let (db, host) = ctx
            .evidence
            .clone()
            .ok_or_else(|| anyhow!("evidence service unavailable"))?;
        let work = Work {
            db,
            node: host,
            settings: Settings::parse(node)?,
            payload: input.envelope.payload.clone(),
            caller: ctx.provenance(),
        };
        let result = tokio::task::spawn_blocking(move || work.run())
            .await
            .map_err(|_| anyhow!("protection interrupted"))?;
        match result {
            Ok((out, grant, files)) => {
                let mut line = ctx.settle.lineage.lock();
                line.files.extend(&files);
                if let Some(grant) = grant {
                    if line.grants.len() >= 256 {
                        return Err(Refusal::error("blocked", "grant_limit"));
                    }
                    line.grants.push(grant);
                }
                Ok(out)
            }
            Err(Error::Review(code)) => Err(Refusal::error("review", code)),
            Err(Error::Denied | Error::Conflict) => {
                Err(Refusal::error("blocked", "release_not_approved"))
            }
            Err(_) => Err(Refusal::error("blocked", "inspection_unavailable")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::flow_engine::dispatcher::{FlowActor, FlowOrigin};
    use crate::flow_engine::node_adapter::test_support::stub_ctx;

    /// Runs the block and reads back the one check it made: how it ended, and the version of
    /// each of its inputs with the decision about it.
    async fn checked(
        ctx: &ExecutionContext,
        config: Value,
        payload: FlowValue,
    ) -> (String, Vec<(String, Option<String>)>) {
        let (db, _) = ctx.evidence.clone().unwrap();
        let before: i64 = db
            .read()
            .unwrap()
            .query_row("SELECT count(*) FROM ml_job_attempts", [], |r| r.get(0))
            .unwrap();
        let node = json!({"id":"p","type":NODE_TYPE,"config":config});
        let mut envelope = FlowEnvelope::empty();
        envelope.payload = payload;
        let input = NodeInput {
            from_node_id: "t".into(),
            from_port: "text".into(),
            envelope: envelope.into(),
        };
        // Without the local classifier the block refuses, and the check is recorded all the same.
        let _ = DataProtection
            .execute(&serde_json::from_value(node).unwrap(), &[input], ctx)
            .await;
        let conn = db.read().unwrap();
        let (attempt, status, version): (String, String, String) = conn
            .query_row(
                "SELECT attempt_id,status,model_version FROM ml_job_attempts
                 ORDER BY rowid LIMIT 1 OFFSET ?1",
                [before],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .unwrap();
        // The rules change between releases that keep the weights, so a check names both.
        let (weights, rules) = (tentaflow_privacy::REVISION, tentaflow_privacy::PROFILE);
        assert_eq!(version, format!("{weights}/{rules}"));
        let mut inputs = conn
            .prepare(
                "SELECT i.version_id,(SELECT s.status FROM data_assessments s
                    WHERE s.version_id=i.version_id ORDER BY s.rowid DESC LIMIT 1)
                 FROM ml_job_inputs i WHERE i.attempt_id=?1 ORDER BY i.ordinal",
            )
            .unwrap();
        let inputs = inputs
            .query_map([attempt], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        (status, inputs)
    }

    #[tokio::test]
    async fn a_record_is_a_versioned_input_of_its_own_check_and_of_no_other_call() {
        const BUS: &str = "tentabus-0000000a";
        const RECORD: &str = r#"{"owner":"Søren Åström","type":"document"}"#;
        let db = crate::db::init(std::path::Path::new(":memory:")).unwrap();
        for (target, format, private, public) in [
            ("records", "json", json!(["/owner"]), json!(["/type"])),
            ("notes", "text", json!([]), json!([])),
        ] {
            let profile = json!({"destination":"bus","scope":BUS,"target":target,"format":format,
                "private_fields":private,"public_fields":public,"purpose":"status",
                "recipient":"quality","risk_assessment":"none","enabled":true});
            db.write()
                .unwrap()
                .execute(
                    "INSERT INTO compliance_releases(org_id,destination,scope,target,profile,revision,actor_id,updated_at)
                     VALUES (?1,'bus',?2,?3,?4,1,'tester',datetime('now'))",
                    [crate::services::org::DEFAULT_ORG_ID, BUS, target, &profile.to_string()],
                )
                .unwrap();
        }
        let mut ctx = stub_ctx();
        ctx.evidence = Some((db.clone(), "node".into()));
        let detect = json!({"mode":"detect","format":"json","private_fields":["/owner"]});
        let untyped = json!({"mode":"detect","private_fields":["/owner"]});
        let pseudonymize = json!({"mode":"pseudonymize","purpose":"summary","target":"reader",
            "format":"json","private_fields":["/owner"]});
        let anonymize = |target: &str| {
            json!({"mode":"anonymize","purpose":"status","profile":"bus","scope":BUS,
                "target":target})
        };
        let text = |text: &str| FlowValue::Text(text.into());
        let parsed = FlowValue::Json(serde_json::from_str(RECORD).unwrap());
        let refused = RECORD.replace('}', r#","note":"outside the profile"}"#);

        let reads = crate::compliance::privacy::installed_detector().is_some();
        let mut versions = Vec::new();
        for (config, payload, outcome) in [
            (detect.clone(), text(RECORD), "completed"),
            (untyped, parsed, "completed"),
            (pseudonymize, text(RECORD), "completed"),
            (anonymize("records"), text(RECORD), "completed"),
            (anonymize("records"), text(&refused), "rejected"),
        ] {
            let (status, inputs) = checked(&ctx, config.clone(), payload).await;
            assert_eq!(status, if reads { outcome } else { "failed" }, "{config}");
            let [(version, decision)] = &inputs[..] else {
                panic!("{config}: {inputs:?}");
            };
            let expected = if reads { "detected" } else { "failed" };
            assert_eq!(decision.as_deref(), Some(expected), "{config}");
            versions.push(version.clone());
        }
        assert!(versions[..4].iter().all(|version| *version == versions[0]));
        assert_ne!(versions[4], versions[0]);

        // What somebody said is no set of data, whichever way it came.
        let question = "Kto podpisał umowę?";
        for (config, payload) in [
            (json!({"mode":"detect"}), text(question)),
            (json!({"mode":"detect"}), FlowValue::Json(json!(question))),
            (anonymize("notes"), text(question)),
        ] {
            let (_, inputs) = checked(&ctx, config.clone(), payload).await;
            assert!(inputs.is_empty(), "{config}");
        }

        // The next call of the run starts without the record, and its own data is not taken for
        // something that came from it.
        let caller = ctx.provenance();
        let line = caller.lineage.unwrap();
        let trace = Trace::resolve(&db, "node", None, &caller.actor, caller.origin, &line).unwrap();
        assert!(line.resolve_inputs(&db, &trace).unwrap().is_empty());
        let next = material::bind(&db, &trace, &line, vec![Part::text("other data")]).unwrap();
        assert_eq!(next.len(), 1);

        // A run that was given a source reads that source, which is not registered again.
        let source = next[0].input.clone();
        ctx.settle.lineage.lock().inputs.push(source.clone());
        let (_, inputs) = checked(&ctx, detect, text(r#"{"owner":"new"}"#)).await;
        assert_eq!(inputs.len(), 1);
        assert_eq!(inputs[0].0, source.version_id);
    }

    #[test]
    #[ignore = "requires the pinned local classifier and ONNX Runtime"]
    fn only_a_matching_invocation_can_reuse_a_flow_marker() {
        let db = crate::db::init(std::path::Path::new(":memory:")).unwrap();
        let mut caller = CallProvenance::new(FlowOrigin::System, FlowActor::system());
        let attached = tentaflow_protocol::ChatAttachment {
            name: "umowa.txt".into(),
            content: "E-mail: probe@example.org".into(),
        };
        let original = material::Original::of(&attached.content);
        let (message, files) = Attachments::compose("Umowa jest gotowa.", &[attached]).unwrap();
        let line = Lineage {
            files,
            ..Default::default()
        };
        caller.lineage = Some(line.clone());
        let run = |settings: Value, text: &str| {
            Work {
                db: db.clone(),
                node: "sender".into(),
                caller: caller.clone(),
                settings: serde_json::from_value(settings).unwrap(),
                payload: FlowValue::Text(text.to_owned()),
            }
            .run()
            .unwrap()
        };
        let source = r#"{ "owner" : "Søren Åström", "type":"document" }"#;
        let rules = json!({"mode":"pseudonymize","purpose":"summary","target":"reader",
            "format":"json","private_fields":["/owner"]});
        let (envelope, grant, files) = run(rules, source);
        // The conversation has a file, but this record does not hold it.
        assert!(files.is_empty());
        let grant = grant.unwrap();
        let sent = envelope.payload.as_text().unwrap();
        assert_eq!(tentaflow_privacy::markers(sent).count(), 1);
        assert!(sent.contains(r#", "type":"document" }"#));
        assert!(!sent.contains("Åström"));
        assert!(!serde_json::to_string(&envelope.meta)
            .unwrap()
            .contains("Søren"));
        assert_eq!(envelope.meta["protection"]["reference"], grant.reference);
        let trace =
            Trace::resolve(&db, "sender", None, &caller.actor, caller.origin, &line).unwrap();
        let restore = |target: &str| -> PrivacyResult<String> {
            let mut receiver = Vault::new(&trace)?;
            receiver.accept(target, vec![grant.clone()]);
            let (response, _) = inspect(&db, &trace, None, "privacy.input", &[], |batch| {
                let delivered = Fields::default().apply(
                    batch,
                    sent,
                    Mode::Pseudonymize,
                    Some(&mut receiver),
                    None,
                )?;
                assert_eq!(delivered, sent);
                assert!(!receiver.restore(&delivered)?.contains("Søren"));
                let echo = tentaflow_privacy::markers(&delivered).next().unwrap();
                receiver.restore(&format!("Osoba: {echo}."))
            })?;
            Ok(response)
        };
        assert!(matches!(
            restore("other"),
            Err(Error::Review("invalid_or_expired_marker"))
        ));
        assert_eq!(restore("reader").unwrap(), "Osoba: Søren Åström.");

        // A file whose data was hidden is still known as that file, and no longer as all of it.
        let rules = json!({"mode":"pseudonymize","purpose":"summary","target":"reader"});
        let (envelope, _, files) = run(rules, &message);
        let sent = envelope.payload.as_text().unwrap();
        assert!(!sent.contains("probe@example.org"));
        let held = files.held(&[sent]);
        let [file] = held.by_file()[0][..] else {
            panic!()
        };
        assert_eq!(file.original(), &original);
        assert!(!file.is_whole());
    }
}
