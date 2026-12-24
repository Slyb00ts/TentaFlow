// ===== File: external_services/mod.rs - foreign HTTP systems the flows of an organization may call =====
//
// An administrator writes the address, the login and who may use the service;
// a flow only names the service. So a flow never holds an address or a
// password, and nothing is reachable until an administrator adds it.
//
//   model.rs   rules of the configuration
//   client.rs  one checked HTTP exchange
//   oauth.rs   client credentials tokens, in memory
//   load.rs    what lies at an address or in a file, for a new service
//   openapi.rs the calls a service offers, from its OpenAPI description
//   soap.rs    a SOAP service: its description, questions and answers
//   release.rs the consent under which anonymized content may go to a service
//   waits.rs   answers a service sends later to a one-time address

pub mod client;
pub mod load;
pub mod model;
mod oauth;
pub mod openapi;
pub(crate) mod release;
pub mod soap;
#[cfg(test)]
mod soap_tests;
#[cfg(test)]
pub(crate) mod testing;
#[cfg(test)]
mod tests;
pub mod waits;

use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::Duration;

use anyhow::Result;
use reqwest::header::HeaderMap;
use reqwest::Method;
use tentaflow_protocol::environment::NodeEnvironment;
use tentaflow_protocol::{
    ExternalServiceCheck, ExternalServiceDetail, ExternalServiceForm, ExternalServiceSubject,
    ExternalServiceSummary,
};

use self::client::{Answer, Call, CallError, Fault};
use self::model::{FormError, Secret, SecretBinding};
use crate::auth::acl::Principal;
use crate::auth::actor::ActorKind;
use crate::code_studio::redact::redact_url;
use crate::crypto::SettingsCipher;
use crate::db::repository::external_services::{
    self as repo, Actor, DbExternalService, SecretChange, ServiceWithFiles, RESOURCE_TYPE,
};
use crate::db::repository::{self, resource_permissions};
use crate::db::DbPool;
use crate::services::org::repo::list_memberships_for_org;

const CHECK_TIMEOUT: Duration = Duration::from_secs(15);
const MAX_SUBJECTS_FOUND: usize = 20;

/// Filled at startup; empty in a dispatcher that never got the node's cipher.
pub type ExternalServicesSlot = Arc<parking_lot::RwLock<Option<Arc<ExternalServices>>>>;

/// A service ready to be called.
#[derive(Debug, Clone)]
pub struct Service {
    pub id: String,
    pub org_id: String,
    pub form: ExternalServiceForm,
    secret: Option<Secret>,
    /// Version of the configuration, so a token fetched with an older one is
    /// not used.
    stamp: i64,
    environment: NodeEnvironment,
}

/// Why a call did not succeed, as the records of a run keep it: the code, by
/// which the console says it in the reader's language, and a sentence for a log.
pub fn reason(code: &str, sentence: &str) -> String {
    format!("external_service.{code}: {sentence}")
}

/// Why a service cannot be called at all. The text has the form of [`reason`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum OpenError {
    #[error("external_service.not_found: the external service does not exist any more; choose another one in the block")]
    NotFound,
    /// Also what a service the caller may not use answers with: its name and
    /// address are not theirs to know.
    #[error("external_service.denied: no permission to use the external service; an administrator grants it in the service settings")]
    Denied,
    #[error("external_service.disabled: the external service is switched off in its settings")]
    Disabled,
    #[error("external_service.secret_missing: the login data of the external service is missing on this server; enter it in the service settings")]
    SecretMissing,
    #[error("external_service.unsupported: this version of TentaFlow does not support this external service")]
    Unsupported,
    #[error("external_service.unavailable: the external service settings could not be read")]
    Unavailable,
}

#[derive(Debug, thiserror::Error)]
pub enum SaveError {
    #[error(transparent)]
    Form(#[from] FormError),
    #[error("external_service.name_taken")]
    NameTaken,
    #[error("external_service.not_found")]
    NotFound,
    #[error("external_service.changed")]
    Changed,
    /// The id a service is brought under belongs to one the organization does
    /// not have or this version cannot read.
    #[error("external_service.id_taken")]
    IdTaken,
    #[error("external_service.unavailable")]
    Db(anyhow::Error),
}

impl From<anyhow::Error> for SaveError {
    fn from(error: anyhow::Error) -> Self {
        use repo::ExternalServiceRepoError as Repo;
        match error.downcast_ref::<Repo>() {
            Some(Repo::NameTaken) => SaveError::NameTaken,
            Some(Repo::NotFound) => SaveError::NotFound,
            Some(Repo::Changed) => SaveError::Changed,
            Some(Repo::IdTaken) => SaveError::IdTaken,
            None => SaveError::Db(error),
        }
    }
}

/// Binds a stored secret to the service, its name and the place it is sent to.
pub fn secret_context(service_id: &str, name: &str, place: &str) -> Vec<u8> {
    format!("external-service-secret|{service_id}|{name}|{place}").into_bytes()
}

/// Whose rights a run uses: the person behind it, or a key that stands for no
/// person. Unattended work of the node and an addon without a person have none.
pub fn principal(
    db: &DbPool,
    kind: ActorKind,
    actor_id: Option<&str>,
    actor_user_id: Option<&str>,
) -> Result<Option<Principal>> {
    let user = actor_user_id.or(match kind {
        ActorKind::User => actor_id,
        ActorKind::ApiKey | ActorKind::Addon | ActorKind::System => None,
    });
    if let Some(user_id) = user {
        let active = repository::get_user_account_by_id(db, user_id)?.filter(|user| user.is_active);
        return Ok(active.map(|user| Principal::User {
            user_id: user.id,
            role: user.role,
        }));
    }
    match (kind, actor_id) {
        (ActorKind::ApiKey, Some(uid)) => Ok(repository::get_api_key_by_uid(db, uid)?
            .filter(|key| key.is_active)
            .map(|key| Principal::ApiKey { uid: key.uid })),
        _ => Ok(None),
    }
}

pub struct ExternalServices {
    db: DbPool,
    cipher: Arc<SettingsCipher>,
    node_id: String,
    tokens: oauth::Tokens,
    descriptions: soap::Descriptions,
    pub callbacks: waits::Callbacks,
    pub holds: waits::Holds,
}

impl ExternalServices {
    pub fn new(db: DbPool, cipher: Arc<SettingsCipher>, node_id: String) -> Self {
        Self {
            db,
            cipher,
            node_id,
            tokens: oauth::Tokens::default(),
            descriptions: soap::Descriptions::default(),
            callbacks: waits::Callbacks::default(),
            holds: waits::Holds::default(),
        }
    }

    pub fn db(&self) -> &DbPool {
        &self.db
    }

    fn actor<'a>(&'a self, user_id: &'a str) -> Actor<'a> {
        Actor {
            user_id: Some(user_id),
            node_id: Some(&self.node_id),
        }
    }

    /// Whether an administrator granted the service, or why it cannot be told.
    pub fn granted(&self, service_id: &str, principal: &Principal) -> Result<bool> {
        resource_permissions::check_subject_default_deny(
            &self.db,
            RESOURCE_TYPE,
            service_id,
            "*",
            principal,
        )
    }

    /// The same where "cannot tell" has to stand for no.
    pub fn may_use(&self, service_id: &str, principal: &Principal) -> bool {
        self.granted(service_id, principal).unwrap_or_else(|error| {
            tracing::warn!(
                service_id,
                "right to an external service could not be read: {error:#}"
            );
            false
        })
    }

    /// The service, for a caller who may use it.
    pub fn open(
        &self,
        org_id: &str,
        service_id: &str,
        principal: Option<&Principal>,
    ) -> Result<Service, OpenError> {
        if !principal.is_some_and(|principal| self.may_use(service_id, principal)) {
            return Err(OpenError::Denied);
        }
        self.load(org_id, service_id)
    }

    /// The service for a wait that was already authorized when it began.
    pub fn load(&self, org_id: &str, service_id: &str) -> Result<Service, OpenError> {
        let unavailable = |error: anyhow::Error| {
            tracing::warn!(service_id, "external service could not be read: {error:#}");
            OpenError::Unavailable
        };
        let row = repo::get(&self.db, org_id, service_id)
            .map_err(unavailable)?
            .ok_or(OpenError::NotFound)?;
        let form = form_of(&row).ok_or(OpenError::Unsupported)?;
        if !form.enabled {
            return Err(OpenError::Disabled);
        }
        let secret = self.stored_secret(service_id, &form).map_err(unavailable)?;
        if model::secret_name(&form.login).is_some() && secret.is_none() {
            return Err(OpenError::SecretMissing);
        }
        Ok(self.service(row.service_id, row.org_id, form, secret, row.updated_at_ms))
    }

    fn service(
        &self,
        id: String,
        org_id: String,
        form: ExternalServiceForm,
        secret: Option<Secret>,
        stamp: i64,
    ) -> Service {
        let environment = crate::services::environment::get_node_environment(&self.db);
        Service {
            id,
            org_id,
            form,
            secret,
            stamp,
            environment,
        }
    }

    /// The encrypted secret of the form, if one is held for the very place the
    /// form sends it to. A service and its secret reach another node apart, so
    /// an address may be here before the password that belongs to it.
    fn held_secret(
        &self,
        service_id: &str,
        form: &ExternalServiceForm,
    ) -> Result<Option<(String, SecretBinding)>> {
        let Some(binding) = model::secret_binding(form) else {
            return Ok(None);
        };
        Ok(repo::secret(&self.db, service_id, binding.name)?
            .filter(|secret| secret.place == binding.place)
            .and_then(|secret| secret.encrypted_value)
            .map(|value| (value, binding)))
    }

    fn stored_secret(
        &self,
        service_id: &str,
        form: &ExternalServiceForm,
    ) -> Result<Option<Secret>> {
        let Some((value, binding)) = self.held_secret(service_id, form)? else {
            return Ok(None);
        };
        let opened = self.cipher.decrypt_bound(
            &value,
            &secret_context(service_id, binding.name, &binding.place),
        )?;
        anyhow::ensure!(
            opened.bound,
            "the stored secret is not bound to its service"
        );
        Ok(Some(Secret::new(opened.value.to_string())))
    }

    pub async fn call(&self, service: &Service, call: &Call) -> Result<Answer, CallError> {
        client::exchange(service, &self.tokens, call).await
    }

    // ----- the administrator's list -----

    /// Every service of the organization, or only those `principal` may use.
    pub fn list(
        &self,
        org_id: &str,
        only_for: Option<&Principal>,
    ) -> Result<Vec<ExternalServiceSummary>> {
        let mut services = Vec::new();
        for row in repo::list(&self.db, org_id)? {
            if only_for.is_some_and(|principal| !self.may_use(&row.service_id, principal)) {
                continue;
            }
            // An entry of a newer version stays on the list, so it can be seen
            // and removed; it cannot be called.
            let form = form_of(&row).unwrap_or_else(|| ExternalServiceForm {
                name: row.service_id.clone(),
                ..Default::default()
            });
            services.push(ExternalServiceSummary {
                secret_missing: self.secret_missing(&row.service_id, &form)?,
                service_id: row.service_id,
                name: form.name,
                base_url: form.base_url,
                description: form.description,
                enabled: form.enabled,
                has_openapi: !form.openapi_url.is_empty(),
                soap: form.soap.is_some(),
            });
        }
        services.sort_by_key(|service| service.name.to_lowercase());
        Ok(services)
    }

    fn secret_missing(&self, service_id: &str, form: &ExternalServiceForm) -> Result<bool> {
        Ok(model::secret_name(&form.login).is_some()
            && self.held_secret(service_id, form)?.is_none())
    }

    pub fn detail(&self, org_id: &str, service_id: &str) -> Result<Option<ExternalServiceDetail>> {
        let Some(row) = repo::get(&self.db, org_id, service_id)? else {
            return Ok(None);
        };
        let Some(form) = form_of(&row) else {
            return Ok(None);
        };
        let secret_missing = self.secret_missing(service_id, &form)?;
        Ok(Some(ExternalServiceDetail {
            secret_set: model::secret_name(&form.login).is_some() && !secret_missing,
            secret_missing,
            allowed: self.allowed(service_id)?,
            used_by: self.used_by(org_id, service_id)?,
            service_id: row.service_id,
            updated_at_ms: row.updated_at_ms,
            form,
        }))
    }

    /// Names of the flows and processes that call the service: the process as it
    /// is drawn now or as it is published.
    fn used_by(&self, org_id: &str, service_id: &str) -> Result<Vec<String>> {
        let conn = self
            .db
            .read()
            .map_err(|_| anyhow::anyhow!("database lock poisoned"))?;
        let mut stmt = conn.prepare(
            "SELECT name FROM (SELECT name FROM flows WHERE instr(flow_json, ?1) > 0 \
             UNION ALL SELECT d.name FROM bpmn_definitions d WHERE d.org_id=?2 AND d.archived=0 \
             AND (instr(d.model_json, ?1) > 0 OR EXISTS(SELECT 1 FROM bpmn_versions v \
             WHERE v.definition_id=d.definition_id AND v.version=d.published_version \
             AND instr(v.model_json, ?1) > 0))) ORDER BY name COLLATE NOCASE",
        )?;
        let names = stmt
            .query_map([service_id, org_id], |row| row.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        Ok(names)
    }

    /// Creates (`service_id` absent) or replaces a service.
    pub fn save(
        &self,
        org_id: &str,
        service_id: Option<&str>,
        expected_updated_at_ms: i64,
        form: ExternalServiceForm,
        secret: Option<&str>,
        user_id: &str,
    ) -> Result<String, SaveError> {
        let form = model::check(form)?;
        let id = match service_id {
            Some(id) if repo::get(&self.db, org_id, id)?.is_none() => {
                return Err(SaveError::NotFound)
            }
            Some(id) => id.to_string(),
            None => uuid::Uuid::new_v4().to_string(),
        };
        let change = match (model::secret_binding(&form), secret) {
            (None, _) => SecretChange::Clear,
            (Some(SecretBinding { name, place }), Some(value)) => {
                model::check_secret(value)?;
                SecretChange::Set {
                    name,
                    encrypted: self
                        .cipher
                        .encrypt_bound(value, &secret_context(&id, name, &place))?,
                    place,
                }
            }
            (Some(_), None) if self.secret_missing(&id, &form)? => {
                return Err(FormError("secret_needed").into());
            }
            (Some(_), None) => SecretChange::Keep,
        };
        let files = match &form.soap {
            Some(soap) => Some(self.files_to_save(&id, soap)?),
            None => None,
        };
        let expected = service_id.map(|_| expected_updated_at_ms);
        self.write(org_id, &id, expected, form, files, change, user_id)?;
        Ok(id)
    }

    /// Writes a service that comes from another server with its files, under the
    /// id it has there: flows name it by that id. A new one is switched off and has no
    /// secret. One that is here keeps its switch, the address it is answered at
    /// and its secret, which works only for the place it was stored for.
    pub fn bring(
        &self,
        org_id: &str,
        service_id: &str,
        mut form: ExternalServiceForm,
        files: Option<String>,
        user_id: &str,
    ) -> Result<(), SaveError> {
        let row = repo::get(&self.db, org_id, service_id)?;
        let here = match &row {
            Some(row) => form_of(row).ok_or(SaveError::IdTaken)?,
            None => ExternalServiceForm::default(),
        };
        // It came without the key that is part of this address here.
        let keep = |address: &mut String, own: String| {
            if *address == redact_url(&own) {
                *address = own;
            }
        };
        keep(&mut form.openapi_url, here.openapi_url);
        if let (Some(soap), Some(own)) = (&mut form.soap, here.soap) {
            keep(&mut soap.wsdl_url, own.wsdl_url);
        }
        let form = model::check(ExternalServiceForm {
            enabled: row.is_some() && here.enabled,
            callback_base_url: here.callback_base_url,
            ..form
        })?;
        let files = match (&form.soap, files) {
            (None, _) => None,
            (Some(soap), Some(files))
                if soap::checked(&soap.description, &soap.port, &files).is_some() =>
            {
                Some(files)
            }
            (Some(_), _) => return Err(FormError("soap_description").into()),
        };
        let change = match model::secret_name(&form.login) {
            Some(_) => SecretChange::Keep,
            None => SecretChange::Clear,
        };
        let expected = row.map(|row| row.updated_at_ms);
        self.write(org_id, service_id, expected, form, files, change, user_id)
    }

    #[allow(clippy::too_many_arguments)]
    fn write(
        &self,
        org_id: &str,
        id: &str,
        expected_updated_at_ms: Option<i64>,
        form: ExternalServiceForm,
        files: Option<String>,
        change: SecretChange,
        user_id: &str,
    ) -> Result<(), SaveError> {
        // Names and addresses are configuration; the login appears by its kind
        // only.
        let details = serde_json::json!({
            "name": form.name,
            "address": form.base_url,
            "internal_network": form.internal_network,
            "enabled": form.enabled,
            "secret_changed": matches!(change, SecretChange::Set { .. }),
        });
        let kind = match form.soap {
            Some(_) => model::KIND_SOAP,
            None => model::KIND_REST,
        };
        let service = DbExternalService {
            service_id: id.to_string(),
            org_id: org_id.to_string(),
            kind: kind.to_string(),
            config_json: serde_json::to_string(&form).map_err(anyhow::Error::from)?,
            created_by: None,
            created_at_ms: 0,
            updated_at_ms: 0,
        };
        let name = form.name.to_lowercase();
        repo::save(
            &self.db,
            ServiceWithFiles { service, files },
            expected_updated_at_ms,
            change,
            &details.to_string(),
            &self.actor(user_id),
            |other| form_of(other).is_some_and(|other| other.name.to_lowercase() == name),
        )?;
        Ok(())
    }

    pub fn delete(&self, org_id: &str, service_id: &str, user_id: &str) -> Result<bool> {
        repo::delete(&self.db, org_id, service_id, &self.actor(user_id))
    }

    /// A form that is not saved, as a service to connect to. A stored secret is
    /// lent only to the place it was stored for.
    async fn unsaved(
        self: &Arc<Self>,
        org_id: &str,
        service_id: Option<String>,
        form: ExternalServiceForm,
        secret: Option<String>,
    ) -> Result<Service, SaveError> {
        let this = self.clone();
        let org = org_id.to_string();
        tokio::task::spawn_blocking(move || -> Result<Service, SaveError> {
            let secret = match (model::secret_name(&form.login), secret) {
                (None, _) => None,
                (Some(_), Some(value)) => {
                    model::check_secret(&value)?;
                    Some(Secret::new(value))
                }
                (Some(_), None) => {
                    let stored = match &service_id {
                        Some(id) if repo::get(&this.db, &org, id)?.is_some() => {
                            this.stored_secret(id, &form)?
                        }
                        _ => None,
                    };
                    Some(stored.ok_or(FormError("secret_needed"))?)
                }
            };
            // An id of its own keeps a token of the unsaved form apart.
            let id = format!("check-{}", uuid::Uuid::new_v4());
            Ok(this.service(id, org, form, secret, 0))
        })
        .await
        .map_err(|error| SaveError::Db(error.into()))?
    }

    /// Tries the form as it stands on the screen.
    pub async fn check(
        self: &Arc<Self>,
        org_id: &str,
        service_id: Option<String>,
        form: ExternalServiceForm,
        secret: Option<String>,
    ) -> Result<ExternalServiceCheck, SaveError> {
        let form = model::check(form)?;
        let is_soap = form.soap.is_some();
        let service = self.unsaved(org_id, service_id, form, secret).await?;
        let tokens = oauth::Tokens::default();
        let call =
            client::join(&service.form.base_url, &service.form.check_path, &[]).map(|url| Call {
                method: Method::GET,
                url,
                headers: HeaderMap::new(),
                body: None,
                timeout: CHECK_TIMEOUT,
            });
        let answer = match &call {
            Ok(call) => client::exchange(&service, &tokens, call).await,
            Err(fault) => Err((*fault).into()),
        };
        Ok(match answer {
            Ok(answer) => ExternalServiceCheck {
                outcome: match answer.status.as_u16() {
                    401 | 403 => Fault::Login.code(),
                    // A SOAP service that is there wants a message, not a visit.
                    400 | 405 | 411 | 415 | 500 if is_soap => "ok",
                    status if status >= 400 => "status",
                    _ => "ok",
                }
                .to_string(),
                status: answer.status.as_u16(),
                duration_ms: answer.duration.as_millis() as u64,
            },
            Err(error) => ExternalServiceCheck {
                outcome: error.fault.code().to_string(),
                status: 0,
                duration_ms: 0,
            },
        })
    }

    // ----- who may use a service -----

    fn allowed(&self, service_id: &str) -> Result<Vec<ExternalServiceSubject>> {
        let mut allowed = Vec::new();
        for rule in resource_permissions::list_for_resource(&self.db, RESOURCE_TYPE, service_id)? {
            if rule.access_level != "allow" {
                continue;
            }
            let name = self.subject_name(&rule.subject_type, &rule.subject_id)?;
            allowed.push(ExternalServiceSubject {
                // A subject deleted since keeps its row until the list is saved.
                name: name.unwrap_or_else(|| rule.subject_id.clone()),
                kind: rule.subject_type,
                id: rule.subject_id,
            });
        }
        Ok(allowed)
    }

    fn subject_name(&self, kind: &str, id: &str) -> Result<Option<String>> {
        Ok(match kind {
            "user" => repository::get_user_account_by_id(&self.db, id)?.map(person_name),
            "group" => repository::list_groups(&self.db)?
                .into_iter()
                .find(|group| group.id == id)
                .map(|group| group.name),
            "api_key" => repository::get_api_key_by_uid(&self.db, id)?
                .filter(|key| key.key_type == "general")
                .map(|key| key.name),
            _ => None,
        })
    }

    /// Replaces the list of who may use the service.
    pub fn set_allowed(
        &self,
        org_id: &str,
        service_id: &str,
        allowed: &[ExternalServiceSubject],
        user_id: &str,
    ) -> Result<Vec<ExternalServiceSubject>, SaveError> {
        let mut wanted = BTreeSet::new();
        for subject in allowed {
            if self.subject_name(&subject.kind, &subject.id)?.is_none() {
                return Err(FormError("subject").into());
            }
            wanted.insert((subject.kind.clone(), subject.id.clone()));
        }
        let held: BTreeSet<(String, String)> =
            resource_permissions::list_for_resource(&self.db, RESOURCE_TYPE, service_id)?
                .into_iter()
                .map(|rule| (rule.subject_type, rule.subject_id))
                .collect();
        repository::with_writer_tx(&self.db, |tx| {
            if repo::get_conn(tx, org_id, service_id)?.is_none() {
                return Err(repo::ExternalServiceRepoError::NotFound.into());
            }
            for (kind, id) in held.difference(&wanted) {
                resource_permissions::clear_tx(tx, RESOURCE_TYPE, service_id, kind, id)?;
            }
            for (kind, id) in &wanted {
                resource_permissions::set_with_action_tx(
                    tx,
                    RESOURCE_TYPE,
                    service_id,
                    kind,
                    id,
                    "*",
                    "allow",
                )?;
            }
            let list = |items: Vec<&(String, String)>| {
                items
                    .iter()
                    .map(|(kind, id)| format!("{kind}:{id}"))
                    .collect::<Vec<_>>()
            };
            let details = serde_json::json!({
                "added": list(wanted.difference(&held).collect()),
                "removed": list(held.difference(&wanted).collect()),
            });
            repository::log_audit_tx(
                tx,
                Some(user_id),
                None,
                "external_service.access",
                Some(&format!("{RESOURCE_TYPE}:{service_id}")),
                Some(&details.to_string()),
                None,
                Some(&self.node_id),
            )
        })?;
        Ok(self.allowed(service_id)?)
    }

    /// People of the organization, groups and general keys whose name contains
    /// `query`. An administrator is not offered: every service is open to them.
    pub fn find_subjects(&self, org_id: &str, query: &str) -> Result<Vec<ExternalServiceSubject>> {
        let query = query.trim().to_lowercase();
        let members: BTreeSet<String> = list_memberships_for_org(&self.db, org_id)?
            .into_iter()
            .map(|(user_id, _)| user_id)
            .collect();
        let people = repository::list_user_accounts(&self.db)?
            .into_iter()
            .filter(|user| user.is_active && user.role != "admin" && members.contains(&user.id))
            .map(|user| ("user", user.id.clone(), person_name(user)));
        let groups = repository::list_groups(&self.db)?
            .into_iter()
            .map(|group| ("group", group.id, group.name));
        let keys = repository::list_api_keys(&self.db)?
            .into_iter()
            .filter(|key| key.is_active && key.key_type == "general")
            .map(|key| ("api_key", key.uid, key.name));
        Ok(people
            .chain(groups)
            .chain(keys)
            .filter(|(_, _, name)| name.to_lowercase().contains(&query))
            .take(MAX_SUBJECTS_FOUND)
            .map(|(kind, id, name)| ExternalServiceSubject {
                kind: kind.to_string(),
                id,
                name,
            })
            .collect())
    }
}

fn person_name(user: crate::db::models::UserAccount) -> String {
    if user.display_name.trim().is_empty() {
        user.username
    } else {
        user.display_name
    }
}

pub(crate) fn form_of(row: &DbExternalService) -> Option<ExternalServiceForm> {
    if ![model::KIND_REST, model::KIND_SOAP].contains(&row.kind.as_str()) {
        return None;
    }
    serde_json::from_str(&row.config_json).ok()
}
