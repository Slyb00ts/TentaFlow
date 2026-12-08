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
#[cfg(not(any(target_os = "ios", target_os = "android")))]
pub mod kafka;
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
mod kafka_tests;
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

#[cfg(test)]
mod kind_router_tests {
    use std::sync::Arc;

    use async_trait::async_trait;

    use super::driver::{BridgeDriver, DriverError, DriverFactory, DriverSpec};
    use super::model::BridgeKind;
    use super::KindRouter;

    /// Answers every connect with its own error code, so a test sees which
    /// factory was asked.
    struct Tagged(&'static str, BridgeKind);

    #[async_trait]
    impl DriverFactory for Tagged {
        async fn connect(&self, _: &DriverSpec) -> Result<Arc<dyn BridgeDriver>, DriverError> {
            Err(DriverError::transient(self.0, "tagged"))
        }
        fn kinds(&self) -> Vec<BridgeKind> {
            vec![self.1]
        }
    }

    fn spec(kind: BridgeKind) -> DriverSpec {
        DriverSpec {
            kind,
            instance_id: String::new(),
            bridge_id: "b".into(),
            endpoint: Default::default(),
            auth: Default::default(),
            limits: Default::default(),
            tls: None,
            secrets: Default::default(),
            addresses: Vec::new(),
        }
    }

    fn router() -> KindRouter {
        KindRouter::new(vec![
            (
                BridgeKind::Mqtt,
                Arc::new(Tagged("from_mqtt", BridgeKind::Mqtt)),
            ),
            (
                BridgeKind::Amqp,
                Arc::new(Tagged("from_amqp", BridgeKind::Amqp)),
            ),
        ])
    }

    #[tokio::test]
    async fn connect_goes_to_the_factory_of_the_kind() {
        let router = router();
        let mqtt = router.connect(&spec(BridgeKind::Mqtt)).await.err();
        let amqp = router.connect(&spec(BridgeKind::Amqp)).await.err();
        assert_eq!(mqtt.map(|e| e.code), Some("from_mqtt".to_string()));
        assert_eq!(amqp.map(|e| e.code), Some("from_amqp".to_string()));
    }

    #[tokio::test]
    async fn an_unregistered_kind_gets_the_no_driver_answer() {
        let error = router().connect(&spec(BridgeKind::Kafka)).await.err();
        let error = error.expect("a refusal");
        assert_eq!(error.code, "driver_unavailable");
        assert!(error.message.contains("kafka"));
    }

    #[test]
    fn kinds_is_the_union_of_what_the_factories_open() {
        assert_eq!(router().kinds(), vec![BridgeKind::Mqtt, BridgeKind::Amqp]);
        assert!(KindRouter::new(Vec::new()).kinds().is_empty());
    }
}
