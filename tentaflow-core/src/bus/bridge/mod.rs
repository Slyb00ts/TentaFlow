// =============================================================================
// File: bus/bridge/mod.rs - TentaBus bridges to external brokers
// =============================================================================
// SUM/tentabus/PLAN-M5-MOSTKI.md, sections 12 and 13. This is the foundation
// only: the configuration model (`model`), and its storage and lifecycle
// (`store`): the bridge row, the dedicated key that acts for it, its secrets.
// Runtime, drivers, wire and dispatch come with later packages.
// =============================================================================
// M5-0d adds the runtime (PLAN-M5-MOSTKI section 14): `supervisor` decides
// which pumps run on this node, `pump_out` and `pump_in` move the messages,
// `driver` is what a protocol implements, and the rest are the pieces the
// pumps share (`mapping`, `backoff`, `status`, `addr_guard`, `tls`).
// =============================================================================

pub mod addr_guard;
#[cfg(not(any(target_os = "ios", target_os = "android")))]
pub mod amqp;
pub mod audit;
pub mod backoff;
pub mod driver;
pub mod mapping;
pub mod metrics;
pub mod model;
#[cfg(not(any(target_os = "ios", target_os = "android")))]
pub mod mqtt;
pub mod net;
pub mod pump;
pub mod pump_in;
pub mod pump_out;
pub mod status;
pub mod store;
pub mod supervisor;
pub mod test_connection;
pub mod tls;

#[cfg(all(test, not(any(target_os = "ios", target_os = "android"))))]
mod amqp_tests;
#[cfg(all(test, not(any(target_os = "ios", target_os = "android"))))]
mod mqtt_tests;
#[cfg(test)]
mod runtime_tests;
#[cfg(test)]
mod test_support;

/// Prefix of the name of the general API key a bridge owns ("Mostek: <name>").
pub const KEY_NAME_PREFIX: &str = "Mostek: ";

/// The `origin` of a call a bridge makes: `publish` stamps it as `tf.origin`.
pub const BRIDGE_ORIGIN: &str = "bridge";

pub use crate::db::repository::bus_bridges::{BridgeRepoError, NO_TOKEN_VERIFIER_PREFIX};

/// A factory that hands each connect to the factory of the bridge's kind
/// (`set_driver_factory` takes one factory, and a build has one per protocol).
/// `kinds()` is the union; a kind nobody registered gets the same answer the
/// build without drivers gives.
pub struct KindRouter(Vec<(model::BridgeKind, std::sync::Arc<dyn driver::DriverFactory>)>);

impl KindRouter {
    pub fn new(
        entries: Vec<(model::BridgeKind, std::sync::Arc<dyn driver::DriverFactory>)>,
    ) -> Self {
        Self(entries)
    }
}

#[async_trait::async_trait]
impl driver::DriverFactory for KindRouter {
    async fn connect(
        &self,
        spec: &driver::DriverSpec,
    ) -> Result<std::sync::Arc<dyn driver::BridgeDriver>, driver::DriverError> {
        match self.0.iter().find(|(kind, _)| *kind == spec.kind) {
            Some((_, factory)) => factory.connect(spec).await,
            None => driver::UnavailableDriverFactory.connect(spec).await,
        }
    }

    fn kinds(&self) -> Vec<model::BridgeKind> {
        let mut kinds = Vec::new();
        for (kind, factory) in &self.0 {
            if factory.kinds().contains(kind) && !kinds.contains(kind) {
                kinds.push(*kind);
            }
        }
        kinds
    }
}

/// Registers the drivers this build has with the runtime. Called once at
/// start, before the engines (and with them the bridges) come up, so that
/// `bridge_kinds` of the capabilities and the connection test are right from
/// the first request. One router sends each connect to the driver of the
/// bridge's kind.
pub fn register_drivers() {
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    supervisor::set_driver_factory(std::sync::Arc::new(KindRouter::new(vec![
        (
            model::BridgeKind::Mqtt,
            std::sync::Arc::new(mqtt::MqttDriverFactory::new()),
        ),
        (
            model::BridgeKind::Amqp,
            std::sync::Arc::new(amqp::AmqpDriverFactory::new()),
        ),
    ])));
}
