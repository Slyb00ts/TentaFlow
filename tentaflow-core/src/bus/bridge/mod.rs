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
pub mod cursor_reset;
pub mod cursor_store;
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
/// build without drivers gives. A kind can be registered (it connects, the
/// connection test works) without being advertised to the screens
/// (`advertised_kinds`).
pub struct KindRouter {
    entries: Vec<(model::BridgeKind, std::sync::Arc<dyn driver::DriverFactory>)>,
    unadvertised: Vec<model::BridgeKind>,
}

impl KindRouter {
    pub fn new(
        entries: Vec<(model::BridgeKind, std::sync::Arc<dyn driver::DriverFactory>)>,
    ) -> Self {
        Self {
            entries,
            unadvertised: Vec::new(),
        }
    }

    /// Keeps `kind` out of `advertised_kinds` while it stays registered.
    pub fn not_advertised(mut self, kind: model::BridgeKind) -> Self {
        self.unadvertised.push(kind);
        self
    }
}

#[async_trait::async_trait]
impl driver::DriverFactory for KindRouter {
    async fn connect(
        &self,
        spec: &driver::DriverSpec,
    ) -> Result<std::sync::Arc<dyn driver::BridgeDriver>, driver::DriverError> {
        match self.entries.iter().find(|(kind, _)| *kind == spec.kind) {
            Some((_, factory)) => factory.connect(spec).await,
            None => driver::UnavailableDriverFactory.connect(spec).await,
        }
    }

    fn kinds(&self) -> Vec<model::BridgeKind> {
        let mut kinds = Vec::new();
        for (kind, factory) in &self.entries {
            if factory.kinds().contains(kind) && !kinds.contains(kind) {
                kinds.push(*kind);
            }
        }
        kinds
    }

    fn advertised_kinds(&self) -> Vec<model::BridgeKind> {
        let mut kinds = self.kinds();
        kinds.retain(|kind| !self.unadvertised.contains(kind));
        kinds
    }
}

/// The router of this build: one driver per protocol.
#[cfg(not(any(target_os = "ios", target_os = "android")))]
fn drivers() -> KindRouter {
    KindRouter::new(vec![
        (
            model::BridgeKind::Mqtt,
            std::sync::Arc::new(mqtt::MqttDriverFactory::new()),
        ),
        (
            model::BridgeKind::Amqp,
            std::sync::Arc::new(amqp::AmqpDriverFactory::new()),
        ),
        (
            model::BridgeKind::Kafka,
            std::sync::Arc::new(kafka::KafkaDriverFactory::new()),
        ),
    ])
    // K10 (PLAN-M5-MOSTKI 18.17) deletes this line: until the Kafka bridge
    // can be saved from the screen and carries messages, the card must not be
    // offered, although the connection and its test already work.
    .not_advertised(model::BridgeKind::Kafka)
}

/// Registers the drivers this build has with the runtime. Called once at
/// start, before the engines (and with them the bridges) come up, so that
/// `bridge_kinds` of the capabilities and the connection test are right from
/// the first request. One router sends each connect to the driver of the
/// bridge's kind.
/// What every producer id of the Kafka in route `route_id` starts with
/// (`kafka::inbound::stream_id`): the deduplication marks of a route are the
/// ones of its topic whose producer id begins with it.
pub fn stream_id_prefix(route_id: &str) -> String {
    format!("br:{route_id}:")
}

pub fn register_drivers() {
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    supervisor::set_driver_factory(std::sync::Arc::new(drivers()));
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
            env: tentaflow_protocol::environment::NodeEnvironment::Dev,
            cursor: None,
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

    #[tokio::test]
    async fn a_kind_that_is_not_advertised_still_connects() {
        let router = router().not_advertised(BridgeKind::Amqp);

        assert_eq!(router.kinds(), vec![BridgeKind::Mqtt, BridgeKind::Amqp]);
        assert_eq!(router.advertised_kinds(), vec![BridgeKind::Mqtt]);
        let amqp = router.connect(&spec(BridgeKind::Amqp)).await.err();
        assert_eq!(amqp.map(|e| e.code), Some("from_amqp".to_string()));
    }

    #[test]
    fn advertised_kinds_default_to_all_of_them() {
        assert_eq!(
            router().advertised_kinds(),
            vec![BridgeKind::Mqtt, BridgeKind::Amqp]
        );
    }

    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    #[test]
    fn this_build_registers_kafka_but_does_not_advertise_it_yet() {
        let router = super::drivers();

        assert!(router.kinds().contains(&BridgeKind::Kafka));
        assert!(!router.advertised_kinds().contains(&BridgeKind::Kafka));
        assert!(router.advertised_kinds().contains(&BridgeKind::Mqtt));
        assert!(router.advertised_kinds().contains(&BridgeKind::Amqp));
    }

    #[test]
    fn kinds_is_the_union_of_what_the_factories_open() {
        assert_eq!(router().kinds(), vec![BridgeKind::Mqtt, BridgeKind::Amqp]);
        assert!(KindRouter::new(Vec::new()).kinds().is_empty());
    }
}
