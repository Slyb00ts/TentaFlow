// =============================================================================
// File: util/log_filter.rs - log directives every TentaFlow binary appends
// =============================================================================
//
// Some libraries print secrets or medical data at their debug and trace
// levels. A binary that lets RUST_LOG choose the level (the server and the
// desktop app both do) appends these directives AFTER the user's value: in an
// EnvFilter a later directive for the same target wins, so even
// RUST_LOG=trace cannot bring those lines back. Keeping the list here means a
// new binary cannot forget one (audit S3-6-2 N7: the desktop app lacked the
// s3s ceiling).

/// Directives that cap libraries which log sensitive content.
///
/// - lapin (the AMQP bridge) logs a message the broker returned WITH its
///   payload and headers, and at trace whole frames, bodies included. Bridge
///   payloads are medical data, so lapin is held at `warn` and its
///   returned-message module at `error`.
/// - rskafka (the Kafka bridge) is held at `warn`: its debug and trace lines
///   carry the cluster metadata, the text of the SASL exchange and the
///   positions of the records that are read.
/// - s3s (the S3 protocol layer) is held at `info`: at debug it prints every
///   response with its body, so an AssumeRole answer would put a session's
///   secret key and token in the log, and its signature check prints the
///   expected signature.
pub const SENSITIVE_LOG_DIRECTIVES: &str =
    "lapin=warn,lapin::returned_messages=error,rskafka=warn,s3s=info";

#[cfg(test)]
mod tests {
    use tracing_subscriber::layer::SubscriberExt;
    use tracing_subscriber::EnvFilter;

    fn enabled(user_level: &str, probe: fn() -> bool) -> bool {
        let filter = EnvFilter::new(format!("{user_level},{}", super::SENSITIVE_LOG_DIRECTIVES));
        let subscriber = tracing_subscriber::registry().with(filter);
        tracing::subscriber::with_default(subscriber, probe)
    }

    /// `RUST_LOG=debug`/`trace` (or a crate-wide `s3s=trace`) never turns on
    /// the s3s debug lines that print responses and expected signatures, nor
    /// the lapin and rskafka lines that carry payloads; the libraries keep
    /// their own ceiling levels and our own targets keep debug.
    #[test]
    fn sensitive_library_lines_stay_off_whatever_rust_log_says() {
        fn s3s_service_debug() -> bool {
            tracing::enabled!(target: "s3s::service", tracing::Level::DEBUG)
        }
        fn s3s_signature_debug() -> bool {
            tracing::enabled!(target: "s3s::ops::signature", tracing::Level::DEBUG)
        }
        fn s3s_info() -> bool {
            tracing::enabled!(target: "s3s::service", tracing::Level::INFO)
        }
        fn lapin_returned_warn() -> bool {
            tracing::enabled!(target: "lapin::returned_messages", tracing::Level::WARN)
        }
        fn lapin_debug() -> bool {
            tracing::enabled!(target: "lapin::channels", tracing::Level::DEBUG)
        }
        fn rskafka_debug() -> bool {
            tracing::enabled!(target: "rskafka::client", tracing::Level::DEBUG)
        }
        fn own_debug() -> bool {
            tracing::enabled!(target: "tentaflow_core::s3", tracing::Level::DEBUG)
        }
        for level in [
            "debug",
            "trace",
            "s3s=trace",
            "s3s=debug",
            "lapin=trace",
            "rskafka=trace",
        ] {
            assert!(!enabled(level, s3s_service_debug), "{level}");
            assert!(!enabled(level, s3s_signature_debug), "{level}");
            assert!(!enabled(level, lapin_returned_warn), "{level}");
            assert!(!enabled(level, lapin_debug), "{level}");
            assert!(!enabled(level, rskafka_debug), "{level}");
        }
        assert!(enabled("info", s3s_info));
        assert!(enabled("debug", own_debug));
    }
}
