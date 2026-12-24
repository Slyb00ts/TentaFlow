// ===== File: external_services/testing.rs - an installation with external services, for tests =====

use std::path::Path;
use std::sync::Arc;

use serde_json::Value;
use tentaflow_protocol::environment::NodeEnvironment;
use tentaflow_protocol::{ExternalServiceForm, ExternalServiceSubject};

use super::ExternalServices;
use crate::crypto::SettingsCipher;
use crate::db::{self, DbPool};
use crate::flow_engine::node_adapters::data_protection::Release;
use crate::services::environment::set_node_environment;

pub const ORG: &str = crate::services::org::DEFAULT_ORG_ID;
const ADMIN: &str = "admin";

pub fn services() -> Arc<ExternalServices> {
    over(db::init(Path::new(":memory:")).expect("db"))
}

/// Services over an existing database. The stand-in for a foreign system listens
/// on this machine, which only a development node may call.
pub fn over(db: DbPool) -> Arc<ExternalServices> {
    set_node_environment(&db, NodeEnvironment::Dev).unwrap();
    let cipher = Arc::new(SettingsCipher::new(&[7u8; 32]));
    Arc::new(ExternalServices::new(db, cipher, "node".into()))
}

pub fn form(address: &str) -> ExternalServiceForm {
    ExternalServiceForm {
        name: "Laboratorium".into(),
        base_url: address.into(),
        internal_network: true,
        enabled: true,
        ..Default::default()
    }
}

/// A SOAP service at `address`, described by `start` of the crate that reads
/// descriptions. It is loaded, as before every save.
pub fn soap_form(services: &ExternalServices, address: &str, start: &str) -> ExternalServiceForm {
    ExternalServiceForm {
        soap: Some(super::soap::tests::loaded(services, start)),
        ..form(address)
    }
}

/// Adds a service `user_id` may use, or nobody but an administrator.
pub fn add(
    services: &ExternalServices,
    form: ExternalServiceForm,
    secret: Option<&str>,
    user_id: Option<&str>,
) -> String {
    let id = services
        .save(ORG, None, 0, form, secret, ADMIN)
        .expect("save the service");
    if let Some(user_id) = user_id {
        allow(services, &id, &[user_id]);
    }
    id
}

pub fn allow(services: &ExternalServices, service_id: &str, users: &[&str]) {
    let allowed: Vec<_> = users
        .iter()
        .map(|id| ExternalServiceSubject {
            kind: "user".into(),
            id: id.to_string(),
            name: String::new(),
        })
        .collect();
    services
        .set_allowed(ORG, service_id, &allowed, ADMIN)
        .expect("grant the service");
}

/// Lets anonymized content go to the service at `address`, by the first
/// revision of the policy. `profile` names the format and its fields.
pub fn consent(services: &ExternalServices, service_id: &str, address: &str, profile: Value) {
    let mut rule = serde_json::json!({
        "destination": "external_service", "scope": service_id, "target": address,
        "private_fields": [], "public_fields": [], "purpose": "badania",
        "recipient": "laboratorium", "risk_assessment": "none", "enabled": true
    });
    for (key, value) in profile.as_object().unwrap() {
        rule[key] = value.clone();
    }
    services
        .db()
        .write()
        .unwrap()
        .execute(
            "INSERT INTO compliance_releases(org_id,destination,scope,target,profile,revision,actor_id,updated_at)
             VALUES (?1,'external_service',?2,?3,?4,1,'tester',datetime('now'))",
            [ORG, service_id, address, &rule.to_string()],
        )
        .unwrap();
}

/// Switches every consent off, the way a new revision of the policy does.
pub fn withdraw(db: &DbPool) {
    db.write()
        .unwrap()
        .execute(
            "UPDATE compliance_releases SET revision=2, profile=json_set(profile,'$.enabled',json('false'))",
            [],
        )
        .unwrap();
}

/// The mark of content anonymized for the service at `address`.
pub fn released(service_id: &str, address: &str) -> Release {
    Release {
        org: ORG.into(),
        destination: "external_service".into(),
        scope: service_id.into(),
        target: address.into(),
        revision: 1,
    }
}
