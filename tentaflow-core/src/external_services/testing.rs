// ===== File: external_services/testing.rs - an installation with external services, for tests =====

use std::path::Path;
use std::sync::Arc;

use tentaflow_protocol::environment::NodeEnvironment;
use tentaflow_protocol::{ExternalServiceForm, ExternalServiceSubject};

use super::ExternalServices;
use crate::crypto::SettingsCipher;
use crate::db::{self, DbPool};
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
