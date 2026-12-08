// =============================================================================
// File: bus/bridge/kafka/mod.rs - the Kafka driver of TentaBus bridges
// =============================================================================
// PLAN-M5-MOSTKI section 18. Wave K1 is the part that needs no network: the
// settings and their validation (`settings`), the classification of failures
// into the fault kinds the runtime understands (`errors`) and the partitioner
// hash of the Java client (`murmur2`). The connection, the out and in routes
// come with the next waves.
// =============================================================================

pub mod errors;
pub mod murmur2;
pub mod settings;

pub use errors::{Failure, FaultKind, TopicSource, Verdict};
pub use settings::{
    validate_config, validate_topic_name, KafkaConfigError, KafkaSettings, OutSettings,
};
