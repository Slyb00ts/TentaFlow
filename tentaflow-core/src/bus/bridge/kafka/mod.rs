// =============================================================================
// File: bus/bridge/kafka/mod.rs - the Kafka driver of TentaBus bridges
// =============================================================================
// PLAN-M5-MOSTKI section 18. Wave K1 is the part that needs no network: the
// settings and their validation (`settings`), the classification of failures
// into the fault kinds the runtime understands (`errors`) and the partitioner
// hash of the Java client (`murmur2`). Wave K2 is the connection: how rskafka
// reaches the brokers and how its errors are read (`transport`), the live
// client (`conn`) and the driver (`driver`). Wave K3 is the out routes (`out`).
// Wave K4 is the in routes (`inbound`) and the position they keep (`cursor`).
// =============================================================================

pub mod conn;
pub mod cursor;
pub mod driver;
pub mod errors;
pub mod inbound;
pub mod murmur2;
pub mod out;
pub mod settings;
pub mod transport;

pub use driver::KafkaDriverFactory;
pub use errors::{Failure, FaultKind, TopicSource, Verdict};
pub use settings::{
    validate_config, validate_topic_name, KafkaConfigError, KafkaSettings, OutSettings,
};
