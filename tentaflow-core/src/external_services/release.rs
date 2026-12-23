// ===== File: external_services/release.rs - content anonymized for a service leaves only under a consent that holds now =====
//
// The "data protection" block anonymizes content for one approved destination.
// Here the destination is one service at one address: a consent for another
// service, or for the address the service had before, does not count. The whole
// call is looked at once more before it leaves, because a block in between may
// have added something, and it is recorded where the bus records what it sends.
//
// Content that carries no such mark was never anonymized for anybody. The right
// to the service decides about it, and nothing here applies.

use std::sync::Arc;
use std::time::Duration;

use anyhow::Result;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use tentaflow_privacy::{Mode, MASK};
use tentaflow_protocol::compliance::ReleaseProfile;

use super::{form_of, ExternalServices, Service, RESOURCE_TYPE};
use crate::bus::privacy::{examined, random_uuid, Extent};
use crate::compliance::governance::catalog::{self, Source};
use crate::compliance::governance::jobs::Trace;
use crate::compliance::governance::{policy, Error, Result as PrivacyResult};
use crate::compliance::privacy::inspection::Inspection;
use crate::compliance::privacy::records::{field_tag, release, Fields};
use crate::db::repository::external_services as repo;
use crate::db::{repository, DbPool};
use crate::error::CoreError;
use crate::flow_engine::dispatcher::CallProvenance;
use crate::flow_engine::node_adapter::ExecutionContext;
use crate::flow_engine::node_adapters::data_protection::authorize_delivery;

/// The name of this kind of destination in the data protection policy.
const DESTINATION: &str = "external_service";
/// How soon a waiting call learns that its consent is gone.
const LOOK_EVERY: Duration = Duration::from_secs(1);
/// Stands in the checked text for the one-time address. Core made that address
/// from random characters, and the detector could take them for an identifier.
const CALLBACK: &str = "answer address of this call";

const SENT: Extent = Extent {
    whole: "outgoing_scanned",
    part: "outgoing_incomplete",
};

fn refused(reason: &'static str) -> anyhow::Error {
    anyhow::Error::new(CoreError::DataProtection { reason })
}

fn refusal(error: Error) -> anyhow::Error {
    refused(match error {
        Error::Review(code) => code,
        Error::Denied | Error::Conflict => "release_not_approved",
        _ => "inspection_unavailable",
    })
}

/// The consent a call of the block runs under.
pub(crate) struct Consent<'a> {
    pub ctx: &'a ExecutionContext,
    pub services: &'a Arc<ExternalServices>,
    pub service: &'a Service,
}

impl Consent<'_> {
    fn needed(&self) -> bool {
        !self.ctx.releases.is_empty()
    }

    /// Whether the content may go to this service now: the policy still allows
    /// it and the service still lies where it did when the policy was written.
    pub async fn check(&self) -> Result<()> {
        if !self.needed() {
            return Ok(());
        }
        let Service {
            id, org_id, form, ..
        } = self.service;
        authorize_delivery(self.ctx, org_id, DESTINATION, id, &form.base_url).await?;
        let (db, org, id) = (self.services.db.clone(), org_id.clone(), id.clone());
        let row = tokio::task::spawn_blocking(move || repo::get(&db, &org, &id)).await;
        match row {
            Ok(Ok(row)) => {
                let now = row.as_ref().and_then(form_of).map(|form| form.base_url);
                if now.as_ref() == Some(&form.base_url) {
                    Ok(())
                } else {
                    Err(refused("release_target_mismatch"))
                }
            }
            _ => Err(refused("evidence_unavailable")),
        }
    }

    /// Resolves when the consent no longer holds, so a call that waits or is
    /// about to be repeated stops with it.
    pub async fn withdrawn(&self) -> anyhow::Error {
        if !self.needed() {
            return std::future::pending().await;
        }
        loop {
            tokio::time::sleep(LOOK_EVERY).await;
            if let Err(refusal) = self.check().await {
                return refusal;
            }
        }
    }

    /// Checks everything the message puts into the call and gives back the body
    /// as it may be sent. `named` are the values of the address and the headers.
    pub async fn protect(
        &self,
        named: Vec<(String, String)>,
        body: Option<Value>,
        callback_url: Option<String>,
    ) -> Result<Option<Value>> {
        if !self.needed() {
            return Ok(body);
        }
        let (db, node) = self
            .ctx
            .evidence
            .clone()
            .ok_or_else(|| refused("evidence_unavailable"))?;
        let outgoing = Outgoing {
            db,
            node,
            caller: self.ctx.provenance(),
            service_id: self.service.id.clone(),
            name: self.service.form.name.clone(),
            address: self.service.form.base_url.clone(),
            named,
            body,
            callback_url,
        };
        tokio::task::spawn_blocking(move || outgoing.release())
            .await
            .map_err(|_| refused("inspection_unavailable"))?
            .map_err(refusal)
    }
}

struct Outgoing {
    db: DbPool,
    node: String,
    caller: CallProvenance,
    service_id: String,
    name: String,
    address: String,
    named: Vec<(String, String)>,
    body: Option<Value>,
    callback_url: Option<String>,
}

impl Outgoing {
    fn approved(&self, org: &str) -> PrivacyResult<(i64, ReleaseProfile)> {
        let conn = self.db.read().map_err(|_| Error::Unavailable)?;
        policy::release(&conn, org, DESTINATION, &self.service_id, &self.address)?
            .ok_or(Error::Denied)
    }

    fn release(mut self) -> PrivacyResult<Option<Value>> {
        let line = self.caller.lineage.take().ok_or(Error::Denied)?;
        let trace = Trace::resolve(
            &self.db,
            &self.node,
            self.caller.org_id.as_deref(),
            &self.caller.actor,
            self.caller.origin,
            &line,
        )?;
        let (revision, rule) = self.approved(&trace.org)?;
        let mut body = match &self.body {
            None => None,
            // Content approved as a record may still travel as its text.
            Some(Value::String(text)) => Some(text.clone()),
            Some(value) => Some(serde_json::to_string(value)?),
        };
        if let Some(url) = &self.callback_url {
            let texts = self.named.iter_mut().map(|(_, value)| value);
            for text in texts.chain(&mut body) {
                if text.contains(CALLBACK) {
                    return Err(Error::Review("schema_mismatch"));
                }
                *text = text.replace(url.as_str(), CALLBACK);
            }
        }
        let digest = {
            let mut hash = Sha256::new();
            let parts = self.named.iter().flat_map(|(name, value)| [name, value]);
            for part in parts.chain(&body) {
                hash.update((part.len() as u64).to_le_bytes());
                hash.update(part.as_bytes());
            }
            hex::encode(hash.finalize())
        };
        let input = catalog::register(
            &self.db,
            &trace.org,
            Source {
                kind: "external_service_input",
                namespace: &self.service_id,
                native_id: &self.address,
                name: &self.name,
                owner: None,
                source_version: &digest,
                digest: &digest,
                manifest: &json!({"records": 1}),
            },
        )?;
        let released = examined(
            &self.db,
            &trace,
            "external_service.anonymize",
            &input,
            &SENT,
            true,
            |scan| {
                for (name, value) in &self.named {
                    free_of_data(scan, name, value)?;
                }
                body.as_deref()
                    .map(|body| self.release_body(scan, &rule, body))
                    .transpose()
            },
        )?;
        if self.approved(&trace.org)?.0 != revision {
            return Err(Error::Conflict);
        }
        let details = json!({
            "service": self.name,
            "address": self.address,
            "recipient": rule.recipient,
            "policy_revision": revision,
            "task_id": trace.task_id,
        });
        repository::log_audit(
            &self.db,
            trace.actor_user_id.as_deref(),
            None,
            "external_service.send_anonymized",
            Some(&format!("{RESOURCE_TYPE}:{}", self.service_id)),
            Some(&details.to_string()),
            None,
            Some(&self.node),
        )
        .map_err(|_| Error::Unavailable)?;
        released
            .map(|text| match &self.callback_url {
                Some(url) => text.replace(CALLBACK, url),
                None => text,
            })
            .map(|text| match (&self.body, rule.format.as_str()) {
                (Some(Value::String(_)), "text") => Ok(Value::String(text)),
                _ => Ok(serde_json::from_str(&text)?),
            })
            .transpose()
    }

    fn release_body(
        &self,
        scan: &mut Inspection<'_>,
        rule: &ReleaseProfile,
        body: &str,
    ) -> PrivacyResult<String> {
        if rule.format == "json" || matches!(self.body, Some(Value::String(_))) {
            return release(scan, rule, body);
        }
        // A text the author put into a JSON body: the profile names no fields,
        // so every value is checked.
        let fields = Fields::default();
        let clean = fields.apply(scan, body, Mode::Anonymize, None, None)?;
        if fields.apply(scan, &clean, Mode::Anonymize, None, None)? != clean {
            return Err(Error::Review("residual_data"));
        }
        Ok(clean)
    }
}

/// A masked address would ask the service for something else, so a value with
/// personal data stops the call instead of being rewritten.
fn free_of_data(scan: &mut Inspection<'_>, name: &str, value: &str) -> PrivacyResult<()> {
    if value.is_empty() || value == MASK || random_uuid(value) {
        return Ok(());
    }
    match scan.rewrite(value, Mode::Anonymize, field_tag(name), None) {
        Ok(checked) if checked.text == value => Ok(()),
        Ok(_) | Err(Error::Review(_)) => Err(Error::Review("personal_data_in_address")),
        Err(error) => Err(error),
    }
}
