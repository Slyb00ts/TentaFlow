// ============ File: privacy.rs - Check the complete outgoing message before deciding its partition or writing a dead letter. ============

use super::{
    correlation, dlq, field_policies,
    topics::{CleanupPolicy, TopicConfig},
    BusCallContext, BusService, BusServiceError, PublishBatch, PublishRecord,
};
use crate::auth::actor::ActorKind;
use crate::compliance::{
    governance::{
        catalog::{self, Source},
        commit, id,
        jobs::{Lineage, Trace},
        now, policy, Error, Result,
    },
    privacy::{
        detector,
        inspection::{inspect, Inspection},
        records::{field_tag, release},
    },
};
use crate::db::DbPool;
use crate::flow_engine::dispatcher::{FlowActor, FlowOrigin};
use bytes::Bytes;
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;
use tentaflow_privacy::Mode;
use tentaflow_protocol::{
    bus::CORRELATION_ID_HEADER,
    compliance::{AssetAssessment, ReleaseProfile, TaskInput},
};

/// Reasons the catalogue shows for a check of the whole content and of a part of it.
pub(super) struct Extent {
    pub whole: &'static str,
    pub part: &'static str,
}

/// Both say that the decision is about the message as it came in: the topic holds another content.
const INPUT: Extent = Extent {
    whole: "input_scanned",
    part: "input_incomplete",
};

/// A batch that passed the check of a protected topic, or its withheld dead letters. The broker
/// stamps no author on such a record: `tf.actor` added after the check would name a person on a
/// message just freed of them. The job evidence and the audit log keep the author.
pub(super) struct Protected {
    /// The call's own correlation id, checked like the message. `None` when no record needs it.
    pub correlation_id: Option<String>,
}

fn opaque_error(error: Error) -> BusServiceError {
    let code = match error {
        Error::Review(code) => code,
        Error::Denied => "profile_disabled",
        Error::Conflict => "policy_changed",
        _ => "protection_unavailable",
    };
    let advice = match code {
        "protected_correlation_id" => " (send a correlation id that says nothing about a person)",
        _ => "",
    };
    BusServiceError::InvalidArgument(format!("protected topic: {code}{advice}"))
}

fn call_correlation(ctx: &BusCallContext) -> Option<&str> {
    ctx.correlation_id
        .as_deref()
        .filter(|id| correlation::validate(id))
}

/// A random identifier holds no personal data, and the classifier can take its digits for an
/// account number.
pub(super) fn random_uuid(id: &str) -> bool {
    id.len() == 36
        && uuid::Uuid::parse_str(id).is_ok_and(|id| matches!(id.get_version_num(), 4 | 7))
}

/// Whether the id carries the account or the key the call acts for, on its own or as a part.
fn names_author(ctx: &BusCallContext, id: &str) -> bool {
    let Some(actor) = ctx
        .actor
        .as_deref()
        .filter(|actor| !actor.is_empty())
        .filter(|_| matches!(ctx.actor_kind, ActorKind::User | ActorKind::ApiKey))
    else {
        return false;
    };
    let (id, actor) = (id.to_ascii_lowercase(), actor.to_ascii_lowercase());
    id.match_indices(actor.as_str()).any(|(at, _)| {
        let before = id[..at].chars().next_back();
        let after = id[at + actor.len()..].chars().next();
        ![before, after]
            .into_iter()
            .flatten()
            .any(|c| c.is_ascii_alphanumeric())
    })
}

/// A masked id links nothing and a replaced one would lie about the link, so an id with personal
/// data stops the publish instead of being rewritten.
fn check_correlation(batch: &mut Inspection<'_>, ctx: &BusCallContext, id: &str) -> Result<()> {
    if names_author(ctx, id) {
        return Err(Error::Review("protected_correlation_id"));
    }
    if random_uuid(id) {
        return Ok(());
    }
    match batch.rewrite(id, Mode::Anonymize, None, None) {
        Ok(screened) if screened.text == id => Ok(()),
        Ok(_) | Err(Error::Review(_)) => Err(Error::Review("protected_correlation_id")),
        Err(error) => Err(error),
    }
}

fn revision(records: &[PublishRecord]) -> String {
    let mut hash = Sha256::new();
    let mut part = |bytes: &[u8]| {
        hash.update((bytes.len() as u64).to_le_bytes());
        hash.update(bytes);
    };
    for r in records {
        part(&r.schema_id.to_le_bytes());
        part(&[u8::from(r.key.is_some())]);
        if let Some(key) = &r.key {
            part(key);
        }
        part(&(r.headers.len() as u64).to_le_bytes());
        for (name, value) in &r.headers {
            part(name.as_bytes());
            part(value);
        }
        part(&r.payload);
    }
    hex::encode(hash.finalize())
}

fn readable(bytes: &[u8]) -> Result<&str> {
    std::str::from_utf8(bytes)
        .ok()
        .filter(|s| !s.contains('\0'))
        .ok_or(Error::Review("binary_record"))
}

fn auxiliary(batch: &mut Inspection<'_>, bytes: &mut Bytes, field: Option<&str>) -> Result<bool> {
    let before = readable(bytes)?;
    if before == tentaflow_privacy::MASK {
        return Ok(false);
    }
    let screened = batch.rewrite(before, Mode::Anonymize, field, None)?.text;
    if screened == before {
        return Ok(false);
    }
    if batch.rewrite(&screened, Mode::Anonymize, None, None)?.text != screened {
        return Err(Error::Review("residual_data"));
    }
    *bytes = Bytes::from(screened);
    Ok(true)
}

fn media_matches(format: &str, media: &str) -> bool {
    let canonical = media.trim().to_ascii_lowercase();
    let mut parts = canonical.split(';').map(str::trim);
    let kind = parts.next().unwrap_or_default();
    if parts.any(|arg| !matches!(arg, "charset=utf-8" | "charset=\"utf-8\"")) {
        return false;
    }
    match format {
        "json" => {
            kind == "application/json"
                || (kind.starts_with("application/") && kind.ends_with("+json"))
        }
        "xml" => matches!(
            kind,
            "application/xml" | "text/xml" | "application/fhir+xml"
        ),
        "hl7v2" => matches!(kind, "application/hl7-v2" | "x-application/hl7-v2+er7"),
        "text" => kind == "text/plain",
        _ => false,
    }
}

fn protect_record(
    batch: &mut Inspection<'_>,
    ctx: &BusCallContext,
    cfg: &TopicConfig,
    rule: &ReleaseProfile,
    record: &mut PublishRecord,
) -> Result<()> {
    if let Some(key) = &mut record.key {
        if auxiliary(batch, key, None)?
            && (cfg.cleanup_policy == CleanupPolicy::Compact || cfg.idempotency_key.is_some())
        {
            return Err(Error::Review("protected_routing_key"));
        }
    }
    let mut seen = BTreeSet::new();
    for (name, value) in &mut record.headers {
        if name.is_empty()
            || name.len() > 128
            || !name
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"-_.".contains(&c))
        {
            return Err(Error::Review("unsafe_header"));
        }
        let lower = name.to_ascii_lowercase();
        if !seen.insert(lower.clone())
            || matches!(
                lower.as_str(),
                "authorization"
                    | "proxy-authorization"
                    | "cookie"
                    | "set-cookie"
                    | "x-api-key"
                    | "x-auth-token"
            )
        {
            return Err(Error::Review("unsafe_header"));
        }
        if lower == "content-type" {
            if !media_matches(&rule.format, readable(value)?) {
                return Err(Error::Review("unsupported_content_type"));
            }
            continue;
        }
        if name == CORRELATION_ID_HEADER {
            let id = readable(value)?;
            // Any other value is not promoted to `tf.correlation_id`: it is an ordinary header.
            if correlation::validate(id) {
                check_correlation(batch, ctx, id)?;
                continue;
            }
        }
        if auxiliary(batch, value, field_tag(&lower))? && cfg.idempotency_key.is_some() {
            return Err(Error::Review("protected_idempotency_key"));
        }
    }
    let raw = readable(&record.payload)?;
    let value = release(batch, rule, raw)?;
    if value.len() > cfg.max_inline_bytes {
        return Err(Error::Review("protected_payload_too_large"));
    }
    record.payload = Bytes::from(value);
    Ok(())
}

impl BusService {
    fn approved_release(&self, org: &str, topic: &str) -> Result<Option<(i64, ReleaseProfile)>> {
        let conn = self.db.read().map_err(|_| Error::Unavailable)?;
        policy::release(&conn, org, "bus", &self.instance_id, topic)
    }

    pub(super) fn private_topic(&self, org: &str, topic: &str) -> bool {
        !matches!(self.approved_release(org, topic), Ok(None))
    }

    pub(super) fn protect_batch(
        &self,
        ctx: &BusCallContext,
        cfg: &TopicConfig,
        batch: &mut PublishBatch,
        broker_dead_letter: bool,
    ) -> std::result::Result<Option<Protected>, BusServiceError> {
        let org = &ctx.org_id;
        if let Some(source) = cfg.name.strip_prefix(dlq::DLQ_TOPIC_PREFIX) {
            if self.private_topic(org, source) {
                if !broker_dead_letter {
                    return Err(opaque_error(Error::Denied));
                }
                let links = self.dead_letter_correlations(ctx, source, &batch.records);
                for (record, link) in batch.records.iter_mut().zip(links) {
                    record.key = None;
                    record.payload = Bytes::new();
                    record.headers.retain(|(name, _)| {
                        matches!(
                            name.as_str(),
                            "dlq.source_topic"
                                | "dlq.reason"
                                | "dlq.source_partition"
                                | "dlq.source_offset"
                                | "dlq.rejected_at_ms"
                                | "dlq.attempts"
                                | "dlq.failed_at_ms"
                        )
                    });
                    record.headers.push((
                        "dlq.error_message".into(),
                        Bytes::from_static(b"content withheld by data policy"),
                    ));
                    if let Some(id) = link {
                        record
                            .headers
                            .push((CORRELATION_ID_HEADER.into(), Bytes::from(id)));
                    }
                }
                return Ok(Some(Protected {
                    correlation_id: None,
                }));
            }
        }
        let Some((revision, rule)) = self
            .approved_release(org, &cfg.name)
            .map_err(opaque_error)?
        else {
            return Ok(None);
        };
        let kind = field_policies::topic_kind(
            &self.db,
            &self.instance_id,
            org,
            &cfg.content_type,
            cfg.schema_id.as_deref(),
        )?;
        let supported = matches!(kind, field_policies::TopicKind::Text(_))
            && ((cfg.content_type.is_empty() && rule.format == "json")
                || media_matches(&rule.format, &cfg.content_type))
            && (rule.format != "text" || cfg.schema_id.is_none());
        if !supported {
            return Err(opaque_error(Error::Review("unsupported_record_format")));
        }
        let correlation_id = self
            .inspect_batch(ctx, cfg, &rule, batch)
            .map_err(opaque_error)?;
        if self
            .approved_release(org, &cfg.name)
            .map_err(opaque_error)?
            .map(|r| r.0)
            != Some(revision)
        {
            return Err(opaque_error(Error::Conflict));
        }
        Ok(Some(Protected { correlation_id }))
    }

    /// Returns the call's own correlation id when a record without a valid one takes it over.
    fn inspect_batch(
        &self,
        ctx: &BusCallContext,
        cfg: &TopicConfig,
        rule: &ReleaseProfile,
        batch: &mut PublishBatch,
    ) -> Result<Option<String>> {
        let digest = revision(&batch.records);
        let count = batch.records.len();
        self.inspected(ctx, cfg, &digest, count, true, |scan| {
            for record in &mut batch.records {
                protect_record(scan, ctx, cfg, rule, record)?;
            }
            let inherited = call_correlation(ctx).filter(|_| {
                batch
                    .records
                    .iter()
                    .any(|r| correlation::from_headers(&r.headers).is_none())
            });
            if let Some(id) = inherited {
                check_correlation(scan, ctx, id)?;
            }
            Ok(inherited.map(str::to_owned))
        })
    }

    /// The correlation id each dead letter of a protected topic keeps. A dead letter is never
    /// refused for its id, or the failed delivery would come back for ever: an id that is not
    /// shown to be free of personal data is left out.
    fn dead_letter_correlations(
        &self,
        ctx: &BusCallContext,
        source: &str,
        records: &[PublishRecord],
    ) -> Vec<Option<String>> {
        let mut links: Vec<Option<String>> = records
            .iter()
            .map(|r| {
                correlation::from_headers(&r.headers)
                    .or(call_correlation(ctx))
                    .filter(|id| !names_author(ctx, id))
                    .map(str::to_owned)
            })
            .collect();
        let unclear: BTreeSet<String> = links
            .iter()
            .flatten()
            .filter(|id| !random_uuid(id))
            .cloned()
            .collect();
        if unclear.is_empty() {
            return links;
        }
        let clean = self
            .topic_config(&ctx.org_id, source)
            .map_err(|_| Error::Unavailable)
            .and_then(|cfg| {
                let digest = revision(records);
                // Only the ids are read here, so the messages stay not fully checked.
                self.inspected(ctx, &cfg, &digest, records.len(), false, |scan| {
                    let mut clean = BTreeSet::new();
                    for id in &unclear {
                        match check_correlation(scan, ctx, id) {
                            Ok(()) => _ = clean.insert(id.clone()),
                            Err(Error::Review(_)) => {}
                            Err(error) => return Err(error),
                        }
                    }
                    Ok(clean)
                })
            })
            .unwrap_or_default();
        for link in &mut links {
            if link
                .as_ref()
                .is_some_and(|id| !random_uuid(id) && !clean.contains(id))
            {
                *link = None;
            }
        }
        links
    }

    /// `whole` says that `work` reads every part of the messages unless it fails.
    fn inspected<T>(
        &self,
        ctx: &BusCallContext,
        cfg: &TopicConfig,
        digest: &str,
        records: usize,
        whole: bool,
        work: impl FnOnce(&mut Inspection<'_>) -> Result<T>,
    ) -> Result<T> {
        let target = format!("{}@{}", cfg.name, cfg.created_at_ms);
        let input = catalog::register(
            &self.db,
            &ctx.org_id,
            Source {
                kind: "bus_input",
                namespace: &self.instance_id,
                native_id: &target,
                name: &cfg.name,
                owner: None,
                source_version: digest,
                digest,
                manifest: &serde_json::json!({"records":records,"schema":cfg.schema_id}),
            },
        )?;
        let actor = FlowActor::from_parts(
            ctx.actor_kind,
            ctx.actor.clone(),
            if ctx.actor_kind == ActorKind::User {
                ctx.actor.clone()
            } else {
                None
            },
        );
        let node = crate::sync::runtime::local_node_id().unwrap_or_else(|| self.local_node_label());
        if node.is_empty() {
            return Err(Error::Unavailable);
        }
        let line = Lineage {
            inputs: vec![input],
            session: ctx.correlation_id.clone(),
            ..Default::default()
        };
        let trace = Trace::resolve(
            &self.db,
            &node,
            Some(&ctx.org_id),
            &actor,
            FlowOrigin::Bus,
            &line,
        )?;
        let input = &line.inputs[0];
        examined(
            &self.db,
            &trace,
            "bus.anonymize",
            input,
            &INPUT,
            whole,
            work,
        )
    }
}

/// Runs a check over the content of `input` and records in the catalogue what it found. `whole`
/// says that `work` reads all of the content unless it fails.
pub(super) fn examined<T>(
    db: &DbPool,
    trace: &Trace,
    kind: &str,
    input: &TaskInput,
    extent: &Extent,
    whole: bool,
    work: impl FnOnce(&mut Inspection<'_>) -> Result<T>,
) -> Result<T> {
    let mut found = None;
    let inputs = std::slice::from_ref(input);
    let result = inspect(db, trace, None, kind, inputs, |scan| {
        let result = work(scan);
        found = Some((scan.categories.clone(), scan.review));
        result
    });
    // A refused message was read as far as the refusal. A technical failure says nothing about
    // the content, which stays unassessed until a check of the same content succeeds.
    let decided = matches!(
        result,
        Ok(_) | Err(Error::Review(_) | Error::Denied | Error::Invalid(_))
    );
    if let Some((categories, review)) = found.filter(|_| decided) {
        let whole = whole && result.is_ok();
        assess(db, trace, input, extent, whole, categories, review)?;
    }
    result.map(|(value, _)| value)
}

fn assess(
    db: &DbPool,
    trace: &Trace,
    input: &TaskInput,
    extent: &Extent,
    whole: bool,
    categories: BTreeSet<String>,
    review: Option<&'static str>,
) -> Result<()> {
    let covered = if whole { extent.whole } else { extent.part };
    let (status, reason) = match review {
        _ if !categories.is_empty() => ("detected", covered),
        Some(reason) => ("uncertain", reason),
        None if whole => ("not_detected", covered),
        None => ("partial", covered),
    };
    let detector = detector();
    commit(db, |tx| {
        // Read under the writer lock: a person may have decided during the check.
        let basis = catalog::input(tx, &trace.org, &input.asset_id, &input.version_id, "")?;
        if let Some(known) = &basis.assessment_id {
            let (known_status, known_reason, known_detector, known_categories): (
                String,
                String,
                Option<String>,
                String,
            ) = tx.query_row(
                "SELECT status,reason,detector,categories FROM data_assessments
                 WHERE org_id=?1 AND assessment_id=?2",
                [&trace.org, known],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )?;
            let same = known_detector.as_deref() == Some(detector.as_str());
            // The content is the same, so a weaker result never replaces a stronger one and
            // a repeated check adds no copy of the decision.
            let settled = match status {
                "detected" => {
                    same && known_status == "detected"
                        && (!whole || known_reason == extent.whole)
                        && categories.is_subset(&serde_json::from_str(&known_categories)?)
                }
                "not_detected" => {
                    same && matches!(known_status.as_str(), "detected" | "not_detected")
                }
                _ => true,
            };
            if settled {
                return Ok(());
            }
        }
        let decision = AssetAssessment {
            assessment_id: id(),
            version_id: input.version_id.clone(),
            status: status.into(),
            categories: categories.into_iter().collect(),
            reason: reason.into(),
            detector: Some(detector),
            task_id: Some(trace.task_id.clone()),
            actor_id: trace.actor_id.clone(),
            created_at: now(),
        };
        catalog::assess(
            tx,
            &trace.org,
            &basis,
            decision,
            trace.actor_user_id.as_deref(),
        )
    })
}
