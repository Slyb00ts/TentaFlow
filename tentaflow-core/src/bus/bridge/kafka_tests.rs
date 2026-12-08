// =============================================================================
// File: bus/bridge/kafka_tests.rs - tests of the Kafka bridge (settings, errors)
// =============================================================================
// Wave K1: nothing here needs a broker. The murmur2 vectors are the ones of
// the Kafka source (`clients/src/test/java/org/apache/kafka/common/utils/
// UtilsTest.java`, `testMurmur2` and `testMurmur2Checksum`).
// =============================================================================

use serde_json::{json, Map, Value};

use super::driver::{ErrorClass, ErrorScope};
use super::kafka::errors::{
    classify, PERMANENT_CORRUPT_MESSAGE, PERMANENT_INVALID_RECORD, PERMANENT_INVALID_TOPIC_NAME,
    PERMANENT_MESSAGE_TOO_LARGE, PERMANENT_PARTITION_NOT_FOUND, PERMANENT_RECORD_LIST_TOO_LARGE,
    PERMANENT_TOPIC_NOT_AUTHORIZED, PERMANENT_TOPIC_NOT_FOUND, PERMANENT_TOPIC_REFUSED,
    SOURCE_GAP_CODE,
};
use super::kafka::murmur2::{murmur2, partition_for_key, to_positive};
use super::kafka::settings::{
    default_client_id, Compression, InSettings, Partitioner, Sasl, StartAt,
};
use super::kafka::*;
use super::model::{BridgeConfig, BridgeKind, BridgeRoute, RouteDirection};
use super::net::NetFault;

fn map(value: Value) -> Map<String, Value> {
    value.as_object().cloned().unwrap_or_default()
}

fn route(direction: RouteDirection, external: Value) -> BridgeRoute {
    BridgeRoute {
        route_id: format!("r-{external}"),
        direction,
        topic: "t".to_string(),
        enabled: true,
        external,
        mapping: Value::Null,
        loop_guard: Value::Null,
        on_reject: Value::Null,
        created_at_ms: None,
    }
}

fn config(endpoint: Value, routes: Vec<BridgeRoute>) -> BridgeConfig {
    BridgeConfig {
        name: "kafka".into(),
        kind: BridgeKind::Kafka,
        environment: "dev".into(),
        endpoint: map(endpoint),
        tls: Map::new(),
        auth: Map::new(),
        limits: None,
        routes,
    }
}

fn hosts() -> Value {
    json!({"hosts": ["broker.example.com:9092"]})
}

fn refusal(cfg: &BridgeConfig) -> KafkaConfigError {
    validate_config(cfg).unwrap_err()
}

fn now() -> u64 {
    1_800_000_000_000
}

// ---------------------------------------------------------------------------
// murmur2
// ---------------------------------------------------------------------------

#[test]
fn murmur2_matches_the_vectors_of_the_kafka_source() {
    for (key, expected) in [
        (&b"21"[..], -973_932_308_i32),
        (b"foobar", -790_332_482),
        (b"a-little-bit-long-string", -985_981_536),
        (b"a-little-bit-longer-string", -1_486_304_829),
        (
            b"lkjh234lh9fiuh90y23oiuhsafujhadof229phr9h19h89h8",
            -58_897_971,
        ),
        (b"abc", 479_470_107),
    ] {
        assert_eq!(
            murmur2(key) as i32,
            expected,
            "{:?}",
            String::from_utf8_lossy(key)
        );
    }
}

/// Java's `SplittableRandom(0).nextBytes`, enough to replay `testMurmur2Checksum`.
struct SplitMix(u64);

impl SplitMix {
    fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    fn fill(&mut self, bytes: &mut [u8]) {
        for chunk in bytes.chunks_mut(8) {
            let mut word = self.next_u64();
            for byte in chunk {
                *byte = word as u8;
                word >>= 8;
            }
        }
    }
}

#[test]
fn murmur2_matches_the_checksum_of_the_kafka_source() {
    let mut random = SplitMix(0);
    let mut checksum: u64 = 0;
    for len in 0..=1000 {
        let mut data = vec![0u8; len];
        for _ in 0..100 {
            random.fill(&mut data);
            checksum = checksum.wrapping_add(u64::from(murmur2(&data)));
        }
    }
    assert_eq!(checksum, 0xc3b8_cf7c_99fc);
}

#[test]
fn the_partition_of_a_key_is_the_positive_hash_modulo_the_count() {
    assert_eq!(
        to_positive(murmur2(b"21")),
        0x7fff_ffff & (-973_932_308_i32 as u32)
    );
    assert_eq!(to_positive(0xffff_ffff), 0x7fff_ffff);
    let hash = to_positive(murmur2(b"foobar"));
    assert_eq!(partition_for_key(b"foobar", 6), Some(hash % 6));
    assert_eq!(partition_for_key(b"foobar", 1), Some(0));
    assert_eq!(partition_for_key(b"foobar", 0), None);
}

// ---------------------------------------------------------------------------
// endpoint, auth and TLS
// ---------------------------------------------------------------------------

#[test]
fn a_minimal_config_is_accepted_and_defaults_apply() {
    let cfg = config(
        hosts(),
        vec![
            route(RouteDirection::Out, json!({"topic": "a.out"})),
            route(RouteDirection::In, json!({"topics": ["a.in"]})),
        ],
    );
    validate_config(&cfg).unwrap();
    let s = KafkaSettings::parse(&cfg.endpoint, &cfg.auth).unwrap();
    assert_eq!(s.hosts, vec![("broker.example.com".to_string(), 9092)]);
    assert_eq!(s.client_id, None);
    assert_eq!(s.compression, Compression::Lz4);
    assert_eq!(s.batch_bytes, 1_000_000);
    assert_eq!(s.connect_timeout.as_millis(), 10_000);
    assert_eq!(s.request_timeout.as_millis(), 30_000);
    assert_eq!(s.metadata_refresh.as_secs(), 60);
    assert_eq!(s.fetch_max_wait.as_millis(), 500);
    assert_eq!(s.fetch_max_bytes, 1_048_576);
    assert_eq!(s.auth, Sasl::None);
    let out = OutSettings::parse(&json!({"topic": "a.out"}), false).unwrap();
    assert_eq!(out.partitioner, Partitioner::Key);
    assert_eq!(out.partition, None);
    let input = InSettings::parse(&json!({"topics": ["a.in"]}), now()).unwrap();
    assert_eq!(input.start, StartAt::Latest);
    assert_eq!(input.max_partitions, 64);
}

#[test]
fn every_endpoint_setting_is_read_at_its_bounds() {
    let cfg = config(
        json!({
            "hosts": ["a", "[::1]:9094"], "port": 9093, "client_id": "tf.Client_1-x",
            "compression": "zstd", "batch_bytes": 1024, "connect_timeout_ms": 120000,
            "request_timeout_ms": 1000, "metadata_refresh_s": 3600,
            "fetch_max_wait_ms": 10, "fetch_max_bytes": 16777216
        }),
        vec![],
    );
    validate_config(&cfg).unwrap();
    let s = KafkaSettings::parse(&cfg.endpoint, &cfg.auth).unwrap();
    assert_eq!(
        s.hosts,
        vec![("a".to_string(), 9093), ("::1".to_string(), 9094)]
    );
    assert_eq!(s.client_id.as_deref(), Some("tf.Client_1-x"));
    assert_eq!(s.compression, Compression::Zstd);
    assert_eq!(s.batch_bytes, 1024);
    assert_eq!(s.metadata_refresh.as_secs(), 3600);
    assert_eq!(s.fetch_max_bytes, 16_777_216);
    for name in ["none", "gzip", "snappy", "lz4", "zstd"] {
        let cfg = config(json!({"hosts": ["h:1"], "compression": name}), vec![]);
        validate_config(&cfg).unwrap();
    }
}

#[test]
fn unknown_and_out_of_range_endpoint_settings_are_refused_with_their_path() {
    let h = || json!(["h:9092"]);
    for (endpoint, field) in [
        (json!({"hosts": h(), "turbo": 1}), "endpoint.turbo"),
        // Settings of other kinds and the ones Kafka does not have.
        (json!({"hosts": h(), "acks": "all"}), "endpoint.acks"),
        (json!({"hosts": h(), "version": "v5"}), "endpoint.version"),
        (json!({"hosts": h(), "vhost": "/"}), "endpoint.vhost"),
        (
            json!({"hosts": h(), "heartbeat_s": 30}),
            "endpoint.heartbeat_s",
        ),
        (
            json!({"hosts": h(), "keepalive_s": 30}),
            "endpoint.keepalive_s",
        ),
        (json!({"hosts": h(), "port": 0}), "endpoint.port"),
        (json!({"hosts": h(), "port": 65536}), "endpoint.port"),
        (json!({"hosts": h(), "client_id": ""}), "endpoint.client_id"),
        (
            json!({"hosts": h(), "client_id": "a b"}),
            "endpoint.client_id",
        ),
        (
            json!({"hosts": h(), "client_id": "c".repeat(256)}),
            "endpoint.client_id",
        ),
        (json!({"hosts": h(), "client_id": 7}), "endpoint.client_id"),
        (
            json!({"hosts": h(), "compression": "brotli"}),
            "endpoint.compression",
        ),
        (
            json!({"hosts": h(), "batch_bytes": 1023}),
            "endpoint.batch_bytes",
        ),
        (
            json!({"hosts": h(), "batch_bytes": 16777217}),
            "endpoint.batch_bytes",
        ),
        (
            json!({"hosts": h(), "connect_timeout_ms": 999}),
            "endpoint.connect_timeout_ms",
        ),
        (
            json!({"hosts": h(), "connect_timeout_ms": 120001}),
            "endpoint.connect_timeout_ms",
        ),
        (
            json!({"hosts": h(), "request_timeout_ms": 999}),
            "endpoint.request_timeout_ms",
        ),
        (
            json!({"hosts": h(), "request_timeout_ms": 300001}),
            "endpoint.request_timeout_ms",
        ),
        (
            json!({"hosts": h(), "metadata_refresh_s": 9}),
            "endpoint.metadata_refresh_s",
        ),
        (
            json!({"hosts": h(), "metadata_refresh_s": 3601}),
            "endpoint.metadata_refresh_s",
        ),
        (
            json!({"hosts": h(), "fetch_max_wait_ms": 9}),
            "endpoint.fetch_max_wait_ms",
        ),
        (
            json!({"hosts": h(), "fetch_max_wait_ms": 10001}),
            "endpoint.fetch_max_wait_ms",
        ),
        (
            json!({"hosts": h(), "fetch_max_bytes": 65535}),
            "endpoint.fetch_max_bytes",
        ),
        (
            json!({"hosts": h(), "fetch_max_bytes": 16777217}),
            "endpoint.fetch_max_bytes",
        ),
        (
            json!({"hosts": h(), "batch_bytes": "big"}),
            "endpoint.batch_bytes",
        ),
    ] {
        assert_eq!(
            refusal(&config(endpoint.clone(), vec![])).field,
            field,
            "{endpoint}"
        );
    }
}

#[test]
fn the_hosts_are_bootstrap_addresses_that_hold_no_login_scheme_or_path() {
    for hosts in [
        json!({}),
        json!({"hosts": []}),
        json!({"hosts": "h:9092"}),
        json!({"hosts": [7]}),
        json!({"hosts": ["h"]}),
        json!({"hosts": ["u:p@h:9092"]}),
        json!({"hosts": ["kafka://h:9092"]}),
        json!({"hosts": ["h:9092/x"]}),
        json!({"hosts": ["::1"]}),
        json!({"hosts": ["h:notaport"]}),
        json!({"hosts": [":9092"]}),
        json!({"hosts": ["[]:9092"]}),
        json!({"hosts": (0..17).map(|n| format!("h{n}:9092")).collect::<Vec<_>>()}),
    ] {
        assert_eq!(
            refusal(&config(hosts.clone(), vec![])).field,
            "endpoint.hosts",
            "{hosts}"
        );
    }
    let sixteen = json!({"hosts": (0..16).map(|n| format!("h{n}:9092")).collect::<Vec<_>>()});
    validate_config(&config(sixteen, vec![])).unwrap();
    validate_config(&config(json!({"hosts": ["h"], "port": 9093}), vec![])).unwrap();
    let e = refusal(&config(json!({"hosts": ["secret:pw@h:9092"]}), vec![]));
    assert!(!e.to_string().contains("pw"), "{e}");
}

#[test]
fn the_default_client_id_is_made_of_the_instance_and_the_bridge() {
    assert_eq!(
        default_client_id("0a1b2c3d-4e5f-6789-abcd-ef0123456789", "b1c2d3e4-ffff"),
        "tf-23456789-b1c2d3e4"
    );
    let cfg = config(hosts(), vec![]);
    let s = KafkaSettings::parse(&cfg.endpoint, &cfg.auth).unwrap();
    assert_eq!(s.client_id_or_default("i-1234", "b-9"), "tf-i1234-b9");
}

fn with_auth(auth: Value) -> BridgeConfig {
    let mut cfg = config(hosts(), vec![]);
    cfg.auth = map(auth);
    cfg
}

#[test]
fn the_login_mechanisms_need_a_user_name_except_none() {
    for (auth, expected) in [
        (json!({}), Sasl::None),
        (json!({"mechanism": "none"}), Sasl::None),
        (
            json!({"mechanism": "plain", "username": "u"}),
            Sasl::Plain {
                username: "u".into(),
            },
        ),
        (
            json!({"mechanism": "scram_sha_256", "username": "u"}),
            Sasl::ScramSha256 {
                username: "u".into(),
            },
        ),
        (
            json!({"mechanism": "scram_sha_512", "username": "u".repeat(255)}),
            Sasl::ScramSha512 {
                username: "u".repeat(255),
            },
        ),
    ] {
        let cfg = with_auth(auth);
        validate_config(&cfg).unwrap();
        assert_eq!(
            KafkaSettings::parse(&cfg.endpoint, &cfg.auth).unwrap().auth,
            expected
        );
    }
    for (auth, field) in [
        (json!({"mechanism": "plain"}), "auth.username"),
        (json!({"mechanism": "scram_sha_256"}), "auth.username"),
        (
            json!({"mechanism": "plain", "username": ""}),
            "auth.username",
        ),
        (
            json!({"mechanism": "plain", "username": "u".repeat(256)}),
            "auth.username",
        ),
        (
            json!({"mechanism": "plain", "username": " u"}),
            "auth.username",
        ),
        (
            json!({"mechanism": "plain", "username": "u\u{0}"}),
            "auth.username",
        ),
        (
            json!({"mechanism": "none", "username": "u"}),
            "auth.username",
        ),
        (json!({"username": "u"}), "auth.username"),
        (
            json!({"mechanism": "gssapi", "username": "u"}),
            "auth.mechanism",
        ),
        (json!({"mechanism": "external"}), "auth.mechanism"),
        (json!({"mechanism": 1}), "auth.mechanism"),
        (
            json!({"mechanism": "plain", "username": "u", "x": 1}),
            "auth.x",
        ),
    ] {
        assert_eq!(refusal(&with_auth(auth.clone())).field, field, "{auth}");
    }
}

#[test]
fn plain_without_tls_is_not_refused_here_because_consent_is_the_save_flag() {
    // `confirm_unencrypted` is a flag of the save request, checked for every
    // kind alike before the driver's validation; the config alone carries no
    // consent, so a prod bridge without TLS is told apart there, not here.
    let mut cfg = with_auth(json!({"mechanism": "plain", "username": "u"}));
    cfg.environment = "prod".into();
    assert!(cfg.tls.is_empty());
    validate_config(&cfg).unwrap();
    // mTLS is the TLS mode with any mechanism.
    cfg.tls = map(json!({"mode": "mutual"}));
    validate_config(&cfg).unwrap();
}

#[test]
fn limits_must_be_whole_numbers() {
    let mut cfg = config(hosts(), vec![]);
    cfg.limits = Some(map(json!({"max_inflight_bytes": "lots"})));
    assert_eq!(refusal(&cfg).field, "limits.max_inflight_bytes");
    cfg.limits = Some(map(json!({"max_inflight_bytes": 1000})));
    validate_config(&cfg).unwrap();
}

// ---------------------------------------------------------------------------
// routes
// ---------------------------------------------------------------------------

#[test]
fn topic_names_follow_the_kafka_rules() {
    for ok in ["a", "a.b-c_d", "A9", &"t".repeat(249), "_x", "a..b", ".a"] {
        validate_topic_name(ok).unwrap_or_else(|e| panic!("{ok}: {e}"));
    }
    for bad in [
        "",
        ".",
        "..",
        "__consumer_offsets",
        "__x",
        &"t".repeat(250),
        "a b",
        "a/b",
        "a:b",
        "tópic",
        "a\n",
        "a*",
    ] {
        assert!(validate_topic_name(bad).is_err(), "{bad:?}");
    }
    let cfg = config(
        hosts(),
        vec![route(RouteDirection::Out, json!({"topic": "__bad"}))],
    );
    let e = refusal(&cfg);
    assert_eq!(e.field, "routes[0].external.topic");
    assert_eq!(e.code, "kafka_topic_invalid");
}

#[test]
fn an_out_route_needs_a_topic_unless_the_mapping_names_a_destination() {
    let none = config(hosts(), vec![route(RouteDirection::Out, json!({}))]);
    assert_eq!(refusal(&none).code, "topic_required");
    let mut by_expression = none.clone();
    by_expression.routes[0].mapping = json!({"destination": "'plant.' + payload.id"});
    validate_config(&by_expression).unwrap();
    // The topic stays allowed next to the expression.
    by_expression.routes[0].external = json!({"topic": "fallback"});
    validate_config(&by_expression).unwrap();
    // An empty field from the form is a topic left to the expression.
    by_expression.routes[0].external = json!({"topic": ""});
    validate_config(&by_expression).unwrap();
    let mut empty = none.clone();
    empty.routes[0].external = json!({"topic": ""});
    assert_eq!(refusal(&empty).code, "topic_required");
}

#[test]
fn the_out_partitioner_and_partition_are_checked_together() {
    let parse = |v: Value| OutSettings::parse(&v, false);
    let fixed = parse(json!({"topic": "t", "partitioner": "fixed", "partition": 9999})).unwrap();
    assert_eq!(fixed.partitioner, Partitioner::Fixed);
    assert_eq!(fixed.partition, Some(9999));
    assert_eq!(
        parse(json!({"topic": "t", "partitioner": "fixed", "partition": 0}))
            .unwrap()
            .partition,
        Some(0)
    );
    assert_eq!(
        parse(json!({"topic": "t", "partitioner": "round"}))
            .unwrap()
            .partitioner,
        Partitioner::Round
    );
    for external in [
        // fixed without a partition
        json!({"topic": "t", "partitioner": "fixed"}),
        json!({"topic": "t", "partitioner": "fixed", "partition": null}),
        // a partition without fixed
        json!({"topic": "t", "partition": 1}),
        json!({"topic": "t", "partitioner": "key", "partition": 1}),
        json!({"topic": "t", "partitioner": "round", "partition": 0}),
        // out of range or not a number
        json!({"topic": "t", "partitioner": "fixed", "partition": 10000}),
        json!({"topic": "t", "partitioner": "fixed", "partition": -1}),
        json!({"topic": "t", "partitioner": "fixed", "partition": "1"}),
    ] {
        let e = parse(external.clone()).unwrap_err();
        assert_eq!(
            (e.field.as_str(), e.code),
            ("external.partition", "partition_range"),
            "{external}"
        );
    }
    let e = parse(json!({"topic": "t", "partitioner": "sticky"})).unwrap_err();
    assert_eq!(e.field, "external.partitioner");
}

#[test]
fn unknown_route_settings_are_refused_for_both_directions() {
    for (direction, external, field) in [
        (
            RouteDirection::Out,
            json!({"topic": "t", "acks": "all"}),
            "routes[0].external.acks",
        ),
        (
            RouteDirection::Out,
            json!({"topic": "t", "topics": ["t"]}),
            "routes[0].external.topics",
        ),
        (
            RouteDirection::In,
            json!({"topics": ["t"], "topic": "t"}),
            "routes[0].external.topic",
        ),
        (
            RouteDirection::In,
            json!({"topics": ["t"], "group": "g"}),
            "routes[0].external.group",
        ),
        (RouteDirection::Out, json!("t"), "routes[0].external"),
    ] {
        let cfg = config(hosts(), vec![route(direction, external)]);
        assert_eq!(refusal(&cfg).field, field);
    }
}

#[test]
fn an_in_route_needs_one_to_sixteen_different_valid_topics() {
    let parse = |v: Value| InSettings::parse(&v, now());
    let many = |n: usize| (0..n).map(|i| format!("t{i}")).collect::<Vec<_>>();
    assert_eq!(parse(json!({"topics": many(1)})).unwrap().topics.len(), 1);
    assert_eq!(parse(json!({"topics": many(16)})).unwrap().topics.len(), 16);
    for external in [
        json!({}),
        json!({"topics": []}),
        json!({"topics": many(17)}),
    ] {
        assert_eq!(
            parse(external.clone()).unwrap_err().code,
            "kafka_topics_count",
            "{external}"
        );
    }
    assert_eq!(
        parse(json!({"topics": ["a", "a"]})).unwrap_err().code,
        "kafka_topics_duplicate"
    );
    for external in [
        json!({"topics": ["__x"]}),
        json!({"topics": ["ok", ".."]}),
        json!({"topics": [7]}),
        json!({"topics": ["a b"]}),
    ] {
        assert_eq!(
            parse(external.clone()).unwrap_err().code,
            "kafka_topic_invalid",
            "{external}"
        );
    }
    assert_eq!(
        parse(json!({"topics": ["ok", "__x"]})).unwrap_err().field,
        "external.topics[1]"
    );
    assert_eq!(
        parse(json!({"topics": "t"})).unwrap_err().field,
        "external.topics"
    );
}

#[test]
fn the_start_position_and_its_timestamp_belong_together() {
    let parse = |v: Value| InSettings::parse(&v, now());
    assert_eq!(
        parse(json!({"topics": ["t"], "start": "earliest"}))
            .unwrap()
            .start,
        StartAt::Earliest
    );
    assert_eq!(
        parse(json!({"topics": ["t"], "start": "latest"}))
            .unwrap()
            .start,
        StartAt::Latest
    );
    for at in [0, 1_700_000_000_000, now() + 86_400_000] {
        assert_eq!(
            parse(json!({"topics": ["t"], "start": "timestamp", "start_timestamp_ms": at}))
                .unwrap()
                .start,
            StartAt::Timestamp(at)
        );
    }
    for external in [
        // timestamp without the time
        json!({"topics": ["t"], "start": "timestamp"}),
        // the time without timestamp
        json!({"topics": ["t"], "start_timestamp_ms": 1}),
        json!({"topics": ["t"], "start": "latest", "start_timestamp_ms": 1}),
        json!({"topics": ["t"], "start": "earliest", "start_timestamp_ms": 1}),
        // out of range
        json!({"topics": ["t"], "start": "timestamp", "start_timestamp_ms": now() + 86_400_001}),
        json!({"topics": ["t"], "start": "timestamp", "start_timestamp_ms": -1}),
        json!({"topics": ["t"], "start": "timestamp", "start_timestamp_ms": "x"}),
    ] {
        let e = parse(external.clone()).unwrap_err();
        assert_eq!(
            (e.field.as_str(), e.code),
            ("external.start_timestamp_ms", "start_timestamp"),
            "{external}"
        );
    }
    assert_eq!(
        parse(json!({"topics": ["t"], "start": "middle"}))
            .unwrap_err()
            .field,
        "external.start"
    );
}

#[test]
fn max_partitions_is_one_to_two_hundred_and_fifty_six() {
    let parse = |n: Value| InSettings::parse(&json!({"topics": ["t"], "max_partitions": n}), now());
    assert_eq!(parse(json!(1)).unwrap().max_partitions, 1);
    assert_eq!(parse(json!(256)).unwrap().max_partitions, 256);
    for n in [json!(0), json!(257), json!("64")] {
        assert_eq!(parse(n).unwrap_err().field, "external.max_partitions");
    }
}

#[test]
fn an_out_topic_that_an_in_route_reads_is_refused_unless_the_echo_is_allowed() {
    let out = || route(RouteDirection::Out, json!({"topic": "plant.a"}));
    let input = || {
        route(
            RouteDirection::In,
            json!({"topics": ["plant.b", "plant.a"]}),
        )
    };
    let looped = config(hosts(), vec![input(), out()]);
    let e = refusal(&looped);
    assert_eq!(
        (e.field.as_str(), e.code),
        ("routes[1].external.topic", "topic_echo")
    );

    let mut allowed = looped.clone();
    allowed.routes[1].loop_guard = json!({"allow_echo": true});
    validate_config(&allowed).unwrap();
    let mut allowed_in = looped.clone();
    allowed_in.routes[0].loop_guard = json!({"allow_echo": true});
    validate_config(&allowed_in).unwrap();

    // Another topic, a switched-off route and an expression are not loops.
    let other = config(
        hosts(),
        vec![
            input(),
            route(RouteDirection::Out, json!({"topic": "plant.c"})),
        ],
    );
    validate_config(&other).unwrap();
    let mut off = looped.clone();
    off.routes[1].enabled = false;
    validate_config(&off).unwrap();
    let mut by_expression = config(
        hosts(),
        vec![input(), route(RouteDirection::Out, json!({}))],
    );
    by_expression.routes[1].mapping = json!({"destination": "'plant.a'"});
    validate_config(&by_expression).unwrap();
}

#[test]
fn the_save_path_reports_a_refusal_in_the_driver_format() {
    use super::test_connection::{check_semantics, ConfigFault};
    let cfg = config(json!({"hosts": ["h:9092"], "acks": 1}), vec![]);
    match check_semantics(&cfg) {
        Err(ConfigFault::Driver {
            field,
            code,
            message,
        }) => {
            assert_eq!(
                format!("{field}: {message} ({code})"),
                "endpoint.acks: is not a Kafka setting (invalid)"
            );
        }
        other => panic!("{other:?}"),
    }
    check_semantics(&config(hosts(), vec![])).unwrap();
}

// ---------------------------------------------------------------------------
// errors
// ---------------------------------------------------------------------------

fn fault(failure: Failure, topic: TopicSource) -> FaultKind {
    match classify(&failure, topic) {
        Verdict::Fault(kind) => kind,
        other => panic!("{failure:?}: {other:?}"),
    }
}

#[test]
fn each_fault_kind_has_the_code_class_and_scope_of_the_plan() {
    use ErrorClass::{Auth, Config, Transient};
    use ErrorScope::{Connection, Route};
    use FaultKind as K;
    let table = [
        (K::AuthRefused, "auth_refused", Auth, Connection),
        (K::SaslMechanism, "sasl_mechanism", Config, Connection),
        (K::TlsCertificate, "tls_certificate", Config, Connection),
        (K::TlsHandshake, "tls_handshake", Config, Connection),
        (K::Protocol, "protocol", Config, Connection),
        (
            K::AddressNotAllowed,
            "address_not_allowed",
            Config,
            Connection,
        ),
        (
            K::AddressUnresolved,
            "address_unresolved",
            Transient,
            Connection,
        ),
        (K::Network, "network", Transient, Connection),
        (K::Closed, "closed", Transient, Connection),
        (K::Timeout, "timeout", Transient, Connection),
        (K::TopicNotAuthorized, "topic_not_authorized", Config, Route),
        (K::TopicNotFound, "topic_not_found", Config, Route),
        (K::PartitionNotFound, "partition_not_found", Config, Route),
        (K::TooManyPartitions, "too_many_partitions", Config, Route),
        (K::RouteInvalid, "route_invalid", Config, Route),
        (K::SourceReset, "source_reset", Config, Route),
        (K::CursorLost, "cursor_lost", Config, Route),
        (K::CursorWrite, "cursor_write", Transient, Route),
        (K::ClockSkew, "clock_skew", Config, Route),
    ];
    for (kind, code, class, scope) in table {
        let error = kind.into_error();
        assert_eq!(kind.code(), code);
        assert_eq!(error.code, code);
        assert_eq!(error.class, class, "{code}");
        assert_eq!(error.scope, scope, "{code}");
        assert_eq!(kind.is_route_scope(), scope == Route, "{code}");
        assert!(!error.message.is_empty());
    }
    assert_eq!(SOURCE_GAP_CODE, "source_gap");
}

#[test]
fn a_handshake_or_protocol_error_after_a_working_connection_is_transient() {
    for kind in [FaultKind::TlsHandshake, FaultKind::Protocol] {
        assert!(kind.is_fatal());
        assert!(!kind.is_fatal_after_connect());
        let error = kind.into_error_after_connect();
        assert_eq!(error.class, ErrorClass::Transient);
        assert_eq!(error.scope, ErrorScope::Connection);
        assert_eq!(error.code, kind.code());
    }
    for kind in [
        FaultKind::AuthRefused,
        FaultKind::TlsCertificate,
        FaultKind::SaslMechanism,
    ] {
        assert!(kind.is_fatal_after_connect());
        assert_eq!(kind.into_error_after_connect(), kind.into_error());
    }
    assert!(!FaultKind::Network.is_fatal());
}

#[test]
fn failures_are_classified_by_the_table_of_the_plan() {
    use FaultKind as K;
    use TopicSource::Fixed;
    for (failure, kind) in [
        (Failure::SaslAuthenticationFailed, K::AuthRefused),
        (Failure::UnsupportedSaslMechanism, K::SaslMechanism),
        (Failure::IllegalSaslState, K::SaslMechanism),
        (Failure::Net(NetFault::Certificate), K::TlsCertificate),
        (Failure::Net(NetFault::Handshake), K::TlsHandshake),
        (Failure::Net(NetFault::Network), K::Network),
        (Failure::Net(NetFault::Timeout), K::Timeout),
        (Failure::Protocol, K::Protocol),
        (Failure::UnsupportedVersion, K::Protocol),
        (Failure::AddressNotAllowed, K::AddressNotAllowed),
        (Failure::AddressUnresolved, K::AddressUnresolved),
        (Failure::Closed, K::Closed),
        (Failure::TopicAuthorizationFailed, K::TopicNotAuthorized),
        (Failure::UnknownTopicOrPartition, K::TopicNotFound),
        (Failure::TopicRefused, K::RouteInvalid),
    ] {
        assert_eq!(fault(failure.clone(), Fixed), kind, "{failure:?}");
    }
}

#[test]
fn leader_and_replica_errors_are_retried_without_blaming_the_connection() {
    for failure in [
        Failure::NotLeaderOrFollower,
        Failure::LeaderNotAvailable,
        Failure::RequestTimedOut,
        Failure::NotEnoughReplicas,
        Failure::KafkaStorageError,
        Failure::Throttled,
        Failure::Other,
    ] {
        for source in [TopicSource::Fixed, TopicSource::Expression] {
            assert!(
                matches!(classify(&failure, source), Verdict::Retry(_)),
                "{failure:?}"
            );
        }
    }
}

#[test]
fn a_topic_from_an_expression_fails_the_message_and_a_fixed_topic_fails_the_route() {
    use TopicSource::{Expression, Fixed};
    assert_eq!(
        classify(&Failure::UnknownTopicOrPartition, Expression),
        Verdict::Permanent(PERMANENT_TOPIC_NOT_FOUND)
    );
    assert_eq!(
        classify(&Failure::TopicRefused, Expression),
        Verdict::Permanent(PERMANENT_TOPIC_REFUSED)
    );
    assert_eq!(
        classify(&Failure::UnknownTopicOrPartition, Fixed),
        Verdict::Fault(FaultKind::TopicNotFound)
    );
    // With ACLs the broker hides whether a topic exists behind "not
    // authorized": one bad expression value must not stop the route.
    assert_eq!(
        classify(&Failure::TopicAuthorizationFailed, Expression),
        Verdict::Permanent(PERMANENT_TOPIC_NOT_AUTHORIZED)
    );
    assert_eq!(
        classify(&Failure::TopicAuthorizationFailed, Fixed),
        Verdict::Fault(FaultKind::TopicNotAuthorized)
    );
    for reason in [
        PERMANENT_TOPIC_NOT_AUTHORIZED,
        PERMANENT_TOPIC_NOT_FOUND,
        PERMANENT_TOPIC_REFUSED,
        PERMANENT_MESSAGE_TOO_LARGE,
        PERMANENT_RECORD_LIST_TOO_LARGE,
        PERMANENT_CORRUPT_MESSAGE,
        PERMANENT_INVALID_RECORD,
        PERMANENT_PARTITION_NOT_FOUND,
        PERMANENT_INVALID_TOPIC_NAME,
    ] {
        let (code, sentence) = reason.split_once(": ").expect("code: sentence");
        assert!(
            code.bytes().all(|b| b.is_ascii_lowercase() || b == b'_'),
            "{reason}"
        );
        assert!(!sentence.is_empty());
    }
}

#[test]
fn request_refusals_are_permanent_and_marked_for_bisection() {
    for failure in [
        Failure::MessageTooLarge,
        Failure::RecordListTooLarge,
        Failure::CorruptMessage,
        Failure::InvalidRecord,
    ] {
        assert!(failure.is_batch_permanent());
        assert!(matches!(
            classify(&failure, TopicSource::Fixed),
            Verdict::Permanent(_)
        ));
    }
    // The time is the same on every record: splitting cannot find a culprit,
    // and the clock of this node is a fault of the route.
    assert!(!Failure::InvalidTimestamp.is_batch_permanent());
    for source in [TopicSource::Fixed, TopicSource::Expression] {
        assert_eq!(
            classify(&Failure::InvalidTimestamp, source),
            Verdict::Fault(FaultKind::ClockSkew)
        );
    }
    assert!(!Failure::NotLeaderOrFollower.is_batch_permanent());
    assert!(!Failure::TopicRefused.is_batch_permanent());
}

#[test]
fn nested_retry_errors_come_down_to_the_cause() {
    // The first attempt hit a restarting broker, the last one a refused login.
    let nested = Failure::Retried(vec![
        Failure::Net(NetFault::Network),
        Failure::Retried(vec![Failure::Closed, Failure::SaslAuthenticationFailed]),
    ]);
    assert_eq!(nested.root_cause(), &Failure::SaslAuthenticationFailed);
    assert_eq!(fault(nested, TopicSource::Fixed), FaultKind::AuthRefused);
    // Nothing fatal among them: the first cause stands.
    let flapping = Failure::Retried(vec![Failure::Net(NetFault::Timeout), Failure::Closed]);
    assert_eq!(fault(flapping, TopicSource::Fixed), FaultKind::Timeout);
    assert_eq!(
        classify(&Failure::Retried(vec![]), TopicSource::Fixed),
        Verdict::Retry("broker_error")
    );
    // A request version the broker dropped is a configuration problem, not
    // a flapping connection.
    assert_eq!(
        fault(
            Failure::Retried(vec![Failure::Closed, Failure::UnsupportedVersion]),
            TopicSource::Fixed
        ),
        FaultKind::Protocol
    );
    assert_eq!(
        classify(
            &Failure::Retried(vec![Failure::NotLeaderOrFollower]),
            TopicSource::Fixed
        ),
        Verdict::Retry("not_leader")
    );
}

// =============================================================================
// Wave K2: the connection (transport, failures, driver, test connection)
// =============================================================================
// Failures are read from real rskafka error values: hand-built where the type
// can be named, and the rest taken from real connects (refused, guarded,
// silent, closed). The brokers are a small in-process Kafka (`mock`) that
// speaks ApiVersions and Metadata v8 and lets a test choose the brokers it
// announces; a live broker is the job of the gate and of the check by hand.
// =============================================================================

mod connection {
    use std::collections::BTreeMap;
    use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU64, AtomicUsize, Ordering};
    use std::sync::Arc;
    use std::time::Duration;

    use rskafka::client::error::{
        Error as ClientError, ProtocolError, RequestContext, RequestError,
    };
    use rskafka::{BackoffError, ConnectionError, SaslError};
    use serde_json::{json, Value};
    use tentaflow_protocol::environment::NodeEnvironment;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::{TcpListener, TcpStream};

    use super::super::driver::{
        BridgeDriver, DriverError, DriverFactory, DriverRoute, DriverSpec, ErrorClass, ErrorScope,
        OutMessage, PlaceState, SendOutcome,
    };
    use super::super::kafka::conn::driver_error;
    use super::super::kafka::errors::PERMANENT_MESSAGE_TOO_LARGE;
    use super::super::kafka::transport::{broker_label, failure_of, server_failure};
    use super::super::kafka::{Failure, KafkaDriverFactory};
    use super::super::model::{BridgeKind, BridgeSecret};
    use super::super::net::NetFault;
    use super::super::test_connection;
    use super::super::tls::{build_client_config, TlsSettings};
    use super::{config, map, route, RouteDirection};

    /// A route the model accepts (its id must be a UUID, its topic 2 to 127 characters).
    pub(super) fn uuid_route(
        direction: RouteDirection,
        external: Value,
    ) -> super::super::model::BridgeRoute {
        let mut route = route(direction, external);
        route.route_id = uuid::Uuid::new_v4().to_string();
        route.topic = "bridge.topic".to_string();
        route
    }

    // ---- failures from real rskafka values --------------------------------

    fn server_error(code: ProtocolError) -> ClientError {
        ClientError::ServerError {
            protocol_error: code,
            error_message: Some("a message the broker wrote".to_string()),
            request: RequestContext::Topic("t".to_string()),
            response: None,
            is_virtual: false,
        }
    }

    #[test]
    fn every_answer_code_of_the_table_is_read() {
        use ProtocolError as E;
        let table = [
            (
                E::SaslAuthenticationFailed,
                Failure::SaslAuthenticationFailed,
            ),
            (
                E::UnsupportedSaslMechanism,
                Failure::UnsupportedSaslMechanism,
            ),
            (E::IllegalSaslState, Failure::IllegalSaslState),
            (E::UnsupportedVersion, Failure::UnsupportedVersion),
            (E::NotLeaderOrFollower, Failure::NotLeaderOrFollower),
            (E::LeaderNotAvailable, Failure::LeaderNotAvailable),
            (E::RequestTimedOut, Failure::RequestTimedOut),
            (E::NotEnoughReplicas, Failure::NotEnoughReplicas),
            (E::NotEnoughReplicasAfterAppend, Failure::NotEnoughReplicas),
            (E::KafkaStorageError, Failure::KafkaStorageError),
            (E::ThrottlingQuotaExceeded, Failure::Throttled),
            (
                E::TopicAuthorizationFailed,
                Failure::TopicAuthorizationFailed,
            ),
            (E::UnknownTopicOrPartition, Failure::UnknownTopicOrPartition),
            (E::InvalidTopicException, Failure::TopicRefused),
            (E::PolicyViolation, Failure::TopicRefused),
            (E::UnsupportedCompressionType, Failure::TopicRefused),
            (E::MessageTooLarge, Failure::MessageTooLarge),
            (E::RecordListTooLarge, Failure::RecordListTooLarge),
            (E::CorruptMessage, Failure::CorruptMessage),
            (E::InvalidTimestamp, Failure::InvalidTimestamp),
            (E::InvalidRecord, Failure::InvalidRecord),
            // Answers to a request we wrote that no retry changes.
            (E::InvalidRequiredAcks, Failure::Protocol),
            (E::InvalidRequest, Failure::Protocol),
            (E::UnsupportedForMessageFormat, Failure::Protocol),
            (
                E::ClusterAuthorizationFailed,
                Failure::TopicAuthorizationFailed,
            ),
            (E::InvalidConfig, Failure::TopicRefused),
            (E::NotController, Failure::Other),
        ];
        for (code, expected) in table {
            assert_eq!(server_failure(code), expected, "{code:?}");
            assert_eq!(failure_of(&server_error(code)), expected, "{code:?}");
        }
    }

    #[test]
    fn a_refused_login_is_found_under_the_retry_nesting() {
        let refused = ConnectionError::SaslFailed(SaslError::ApiError(
            ProtocolError::SaslAuthenticationFailed,
        ));
        let nested = ClientError::Connection(ConnectionError::RetryFailed(
            BackoffError::DeadlineExceded {
                deadline: Duration::ZERO,
                // The retry loop keeps the error behind an `Arc<dyn Error>`.
                source: Box::new(Arc::<dyn std::error::Error + Send + Sync>::from(
                    Box::new(refused) as Box<dyn std::error::Error + Send + Sync>,
                )),
            },
        ));
        assert_eq!(
            failure_of(&nested).root_cause(),
            &Failure::SaslAuthenticationFailed
        );
        let error = driver_error(&failure_of(&nested), false);
        assert_eq!(
            (error.class, error.code.as_str()),
            (ErrorClass::Auth, "auth_refused")
        );
    }

    #[test]
    fn sasl_failures_are_sorted_by_what_the_listener_said() {
        let sasl =
            |e: SaslError| failure_of(&ClientError::Connection(ConnectionError::SaslFailed(e)));
        assert_eq!(
            sasl(SaslError::UnsupportedSaslMechanism),
            Failure::UnsupportedSaslMechanism
        );
        assert_eq!(
            sasl(SaslError::ApiError(ProtocolError::UnsupportedSaslMechanism)),
            Failure::UnsupportedSaslMechanism
        );
        assert_eq!(
            sasl(SaslError::ApiError(ProtocolError::IllegalSaslState)),
            Failure::IllegalSaslState
        );
        let error = driver_error(&sasl(SaslError::UnsupportedSaslMechanism), false);
        assert_eq!(
            (error.class, error.code.as_str()),
            (ErrorClass::Config, "sasl_mechanism")
        );
    }

    #[test]
    fn io_errors_are_sorted_into_the_kinds_of_the_table() {
        let io = |kind: std::io::ErrorKind| {
            failure_of(&ClientError::Request(RequestError::IO(kind.into())))
        };
        assert_eq!(io(std::io::ErrorKind::ConnectionReset), Failure::Closed);
        assert_eq!(io(std::io::ErrorKind::BrokenPipe), Failure::Closed);
        assert_eq!(io(std::io::ErrorKind::UnexpectedEof), Failure::Protocol);
        assert_eq!(
            io(std::io::ErrorKind::TimedOut),
            Failure::Net(NetFault::Timeout)
        );
        assert_eq!(
            io(std::io::ErrorKind::ConnectionRefused),
            Failure::Net(NetFault::Network)
        );
        // A poisoned connection says what poisoned it.
        let poisoned = ClientError::Request(RequestError::Poisoned(Arc::new(RequestError::IO(
            std::io::ErrorKind::ConnectionReset.into(),
        ))));
        assert_eq!(failure_of(&poisoned), Failure::Closed);
    }

    #[test]
    fn a_tls_failure_is_told_by_its_rustls_cause() {
        let tls = |error: rustls::Error| {
            failure_of(&ClientError::Request(RequestError::IO(
                std::io::Error::new(std::io::ErrorKind::InvalidData, error),
            )))
        };
        assert_eq!(
            tls(rustls::Error::InvalidCertificate(
                rustls::CertificateError::UnknownIssuer
            )),
            Failure::Net(NetFault::Certificate)
        );
        assert_eq!(
            tls(rustls::Error::AlertReceived(
                rustls::AlertDescription::HandshakeFailure
            )),
            Failure::Net(NetFault::Handshake)
        );
    }

    #[test]
    fn our_own_and_the_client_timeouts_are_timeouts() {
        assert_eq!(
            failure_of(&ClientError::Connection(ConnectionError::ConnectTimeout {
                broker: "b:1".into(),
                limit: Duration::from_secs(1),
            })),
            Failure::Net(NetFault::Timeout)
        );
        assert_eq!(
            failure_of(&ClientError::Timeout),
            Failure::Net(NetFault::Timeout)
        );
        assert_eq!(
            failure_of(&ClientError::InvalidResponse("x".into())),
            Failure::Protocol
        );
    }

    #[test]
    fn what_a_broker_wrote_never_reaches_the_driver_error() {
        let error = driver_error(
            &failure_of(&server_error(ProtocolError::TopicAuthorizationFailed)),
            true,
        );
        assert!(!format!("{error:?}").contains("a message the broker wrote"));
        assert_eq!(error.code, "topic_not_authorized");
        assert_eq!(error.scope, ErrorScope::Route);
    }

    // ---- a small Kafka ----------------------------------------------------

    /// What the mock says about a topic. `ops` is the bit field of the
    /// authorized operations (`i32::MIN`: not reported).
    #[derive(Clone)]
    struct MockTopic {
        name: &'static str,
        partitions: i32,
        ops: i32,
    }

    const READ: i32 = 1 << 3;
    const WRITE: i32 = 1 << 4;
    const DESCRIBE: i32 = 1 << 8;

    fn topic(name: &'static str, partitions: i32, ops: i32) -> MockTopic {
        MockTopic {
            name,
            partitions,
            ops,
        }
    }

    struct Mock {
        port: u16,
        accepted: Arc<AtomicUsize>,
        /// Once set, a Metadata request is never answered.
        hang_metadata: Arc<AtomicBool>,
        /// What a Produce request is answered with: the error code of the
        /// partition (0 takes the records), or `HANG` for no answer at all.
        produce_answer: Arc<AtomicI32>,
        /// The Produce requests received.
        produced: Arc<AtomicUsize>,
        /// The `throttle_time_ms` a Produce answer carries.
        produce_throttle: Arc<AtomicI32>,
        /// How long a Produce answer is held back, in milliseconds.
        produce_delay: Arc<AtomicU64>,
        task: tokio::task::JoinHandle<()>,
    }

    impl Drop for Mock {
        fn drop(&mut self) {
            self.task.abort();
        }
    }

    fn put_string(out: &mut Vec<u8>, text: &str) {
        out.extend((text.len() as i16).to_be_bytes());
        out.extend(text.as_bytes());
    }

    /// The answer of a mock broker that never answers a Produce request.
    const HANG: i32 = i32::MIN;

    fn api_versions_response(metadata_max: i16) -> Vec<u8> {
        // v3: error, compact array of (key, min, max, tags), throttle, tags.
        let mut body = 0i16.to_be_bytes().to_vec();
        body.push(4); // three entries, compact length is count + 1
        for (key, min, max) in [(18i16, 0i16, 3i16), (3, 0, metadata_max), (0, 3, 7)] {
            for n in [key, min, max] {
                body.extend(n.to_be_bytes());
            }
            body.push(0);
        }
        body.extend(0i32.to_be_bytes());
        body.push(0);
        body
    }

    fn metadata_response(
        request: &[u8],
        version: i16,
        brokers: &[(i32, String, i32)],
        topics: &[MockTopic],
    ) -> Vec<u8> {
        // Header v1: key, version, correlation, client id; body v8 (v5 without
        // the leader epoch and the authorized operations): topics.
        let client_id = i16::from_be_bytes([request[8], request[9]]).max(0) as usize;
        let mut at = 10 + client_id;
        let count = i32::from_be_bytes(request[at..at + 4].try_into().unwrap());
        at += 4;
        let mut asked: Option<Vec<String>> = (count >= 0).then(Vec::new);
        for _ in 0..count.max(0) {
            let len = i16::from_be_bytes([request[at], request[at + 1]]) as usize;
            at += 2;
            let name = String::from_utf8_lossy(&request[at..at + len]).to_string();
            at += len;
            asked.as_mut().unwrap().push(name);
        }

        let mut body = 0i32.to_be_bytes().to_vec(); // throttle
        body.extend((brokers.len() as i32).to_be_bytes());
        for (id, host, port) in brokers {
            body.extend(id.to_be_bytes());
            put_string(&mut body, host);
            body.extend(port.to_be_bytes());
            body.extend((-1i16).to_be_bytes()); // rack
        }
        body.extend((-1i16).to_be_bytes()); // cluster id
        body.extend(brokers[0].0.to_be_bytes()); // controller
        let listed: Vec<(String, Option<&MockTopic>)> = match asked {
            None => topics
                .iter()
                .map(|t| (t.name.to_string(), Some(t)))
                .collect(),
            Some(names) => names
                .into_iter()
                .map(|n| {
                    let found = topics.iter().find(|t| t.name == n);
                    (n, found)
                })
                .collect(),
        };
        body.extend((listed.len() as i32).to_be_bytes());
        for (name, found) in listed {
            let error: i16 = if found.is_some() { 0 } else { 3 };
            body.extend(error.to_be_bytes());
            put_string(&mut body, &name);
            body.push(0); // internal
            let partitions = found.map_or(0, |t| t.partitions);
            body.extend(partitions.to_be_bytes());
            for index in 0..partitions {
                body.extend(0i16.to_be_bytes());
                body.extend(index.to_be_bytes());
                body.extend(brokers[index as usize % brokers.len()].0.to_be_bytes()); // leader
                if version >= 7 {
                    body.extend(0i32.to_be_bytes()); // leader epoch
                }
                for _ in 0..3 {
                    // replicas, in-sync replicas, offline replicas
                    body.extend(0i32.to_be_bytes());
                }
            }
            if version >= 8 {
                body.extend(found.map_or(i32::MIN, |t| t.ops).to_be_bytes());
            }
        }
        if version >= 8 {
            body.extend(i32::MIN.to_be_bytes()); // cluster operations
        }
        body
    }

    /// The answer to a Produce request (v7) for its one topic and partition.
    fn produce_response(request: &[u8], error: i16, throttle: i32) -> Vec<u8> {
        // Header v1, then: transactional id, acks, timeout, topics.
        let client_id = i16::from_be_bytes([request[8], request[9]]).max(0) as usize;
        let mut at = 10 + client_id;
        let transactional = i16::from_be_bytes([request[at], request[at + 1]]).max(0) as usize;
        at += 2 + transactional + 2 + 4 + 4; // id, acks, timeout, topic count
        let name_len = i16::from_be_bytes([request[at], request[at + 1]]) as usize;
        let name = String::from_utf8_lossy(&request[at + 2..at + 2 + name_len]).to_string();
        at += 2 + name_len + 4; // name, partition count
        let index = i32::from_be_bytes(request[at..at + 4].try_into().unwrap());

        let mut body = 1i32.to_be_bytes().to_vec();
        put_string(&mut body, &name);
        body.extend(1i32.to_be_bytes());
        body.extend(index.to_be_bytes());
        body.extend(error.to_be_bytes());
        body.extend(0i64.to_be_bytes()); // base offset
        body.extend((-1i64).to_be_bytes()); // log append time
        body.extend(0i64.to_be_bytes()); // log start offset
        body.extend(throttle.to_be_bytes());
        body
    }

    /// What a mock broker does with the Produce requests it gets.
    #[derive(Clone)]
    struct ProduceBehavior {
        answer: Arc<AtomicI32>,
        throttle: Arc<AtomicI32>,
        delay: Arc<AtomicU64>,
        count: Arc<AtomicUsize>,
    }

    async fn serve_connection(
        mut stream: TcpStream,
        brokers: Vec<(i32, String, i32)>,
        topics: Vec<MockTopic>,
        hang_metadata: Arc<AtomicBool>,
        produce: ProduceBehavior,
        metadata_max: i16,
    ) {
        loop {
            let mut size = [0u8; 4];
            if stream.read_exact(&mut size).await.is_err() {
                return;
            }
            let mut request = vec![0u8; i32::from_be_bytes(size) as usize];
            if stream.read_exact(&mut request).await.is_err() {
                return;
            }
            let body = match i16::from_be_bytes([request[0], request[1]]) {
                18 => api_versions_response(metadata_max),
                3 if hang_metadata.load(Ordering::SeqCst) => {
                    std::future::pending::<()>().await;
                    return;
                }
                3 => metadata_response(&request, metadata_max, &brokers, &topics),
                0 => {
                    produce.count.fetch_add(1, Ordering::SeqCst);
                    let delay = produce.delay.load(Ordering::SeqCst);
                    if delay > 0 {
                        tokio::time::sleep(Duration::from_millis(delay)).await;
                    }
                    match produce.answer.load(Ordering::SeqCst) {
                        HANG => {
                            std::future::pending::<()>().await;
                            return;
                        }
                        error => produce_response(
                            &request,
                            error as i16,
                            produce.throttle.load(Ordering::SeqCst),
                        ),
                    }
                }
                _ => return,
            };
            let mut frame = ((body.len() + 4) as i32).to_be_bytes().to_vec();
            frame.extend(&request[4..8]); // correlation id
            frame.extend(body);
            if stream.write_all(&frame).await.is_err() {
                return;
            }
        }
    }

    /// A broker that announces `brokers(port)` and knows `topics`.
    async fn mock(
        brokers: impl Fn(u16) -> Vec<(i32, String, i32)>,
        topics: Vec<MockTopic>,
    ) -> Mock {
        mock_speaking(8, brokers, topics).await
    }

    /// The same, for a broker whose newest Metadata version is `metadata_max`.
    async fn mock_speaking(
        metadata_max: i16,
        brokers: impl Fn(u16) -> Vec<(i32, String, i32)>,
        topics: Vec<MockTopic>,
    ) -> Mock {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        serve(listener, brokers(port), topics, metadata_max)
    }

    /// Serves the brokers `brokers` on `listener`.
    fn serve(
        listener: TcpListener,
        brokers: Vec<(i32, String, i32)>,
        topics: Vec<MockTopic>,
        metadata_max: i16,
    ) -> Mock {
        let port = listener.local_addr().unwrap().port();
        let accepted = Arc::new(AtomicUsize::new(0));
        let hang_metadata = Arc::new(AtomicBool::new(false));
        let produce_answer = Arc::new(AtomicI32::new(0));
        let produced = Arc::new(AtomicUsize::new(0));
        let produce_throttle = Arc::new(AtomicI32::new(0));
        let produce_delay = Arc::new(AtomicU64::new(0));
        let behavior = ProduceBehavior {
            answer: produce_answer.clone(),
            throttle: produce_throttle.clone(),
            delay: produce_delay.clone(),
            count: produced.clone(),
        };
        let task = tokio::spawn({
            let (accepted, hang) = (accepted.clone(), hang_metadata.clone());
            async move {
                while let Ok((stream, _)) = listener.accept().await {
                    accepted.fetch_add(1, Ordering::SeqCst);
                    tokio::spawn(serve_connection(
                        stream,
                        brokers.clone(),
                        topics.clone(),
                        hang.clone(),
                        behavior.clone(),
                        metadata_max,
                    ));
                }
            }
        });
        Mock {
            port,
            accepted,
            hang_metadata,
            produce_answer,
            produced,
            produce_throttle,
            produce_delay,
            task,
        }
    }

    fn itself(port: u16) -> Vec<(i32, String, i32)> {
        vec![(1, "127.0.0.1".into(), i32::from(port))]
    }

    fn cluster() -> Vec<MockTopic> {
        vec![
            topic("orders", 3, READ | WRITE | DESCRIBE),
            topic("readonly", 1, READ | DESCRIBE),
            topic("unreported", 2, i32::MIN),
        ]
    }

    /// A port nobody listens on.
    async fn closed_port() -> u16 {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        listener.local_addr().unwrap().port()
    }

    fn spec_for(hosts: &[String], extra: Value, tls: Value, env: NodeEnvironment) -> DriverSpec {
        let mut endpoint =
            json!({"hosts": hosts, "connect_timeout_ms": 1000, "request_timeout_ms": 1000});
        endpoint
            .as_object_mut()
            .unwrap()
            .extend(extra.as_object().cloned().unwrap_or_default());
        DriverSpec {
            kind: BridgeKind::Kafka,
            instance_id: "inst-0000".into(),
            bridge_id: "bridge-1".into(),
            endpoint: map(endpoint),
            auth: Default::default(),
            limits: Default::default(),
            tls: build_client_config(&TlsSettings::from_json(&map(tls)).unwrap(), None).unwrap(),
            secrets: BTreeMap::from([("password".to_string(), BridgeSecret::new("pw".into()))]),
            addresses: Vec::new(),
            env,
        }
    }

    fn plain_spec(port: u16) -> DriverSpec {
        spec_for(
            &[format!("127.0.0.1:{port}")],
            json!({}),
            json!({}),
            NodeEnvironment::Dev,
        )
    }

    async fn connect(spec: &DriverSpec) -> Result<Arc<dyn BridgeDriver>, DriverError> {
        KafkaDriverFactory::new().connect(spec).await
    }

    fn out_route(id: &str, external: Value) -> DriverRoute {
        DriverRoute {
            route_id: id.to_string(),
            external,
        }
    }

    fn code_of(result: &Result<PlaceState, DriverError>) -> String {
        match result {
            Ok(state) => format!("{state:?}"),
            Err(e) => e.code.clone(),
        }
    }

    #[tokio::test]
    async fn the_router_hands_a_kafka_bridge_to_the_kafka_factory() {
        let router = super::super::KindRouter::new(vec![(
            BridgeKind::Kafka,
            Arc::new(KafkaDriverFactory::new()),
        )]);
        assert_eq!(router.kinds(), vec![BridgeKind::Kafka]);
        // The driver of the kind answers (it refuses a spec without hosts),
        // not the "no driver in this build" answer.
        let mut spec = plain_spec(1);
        spec.endpoint.clear();
        let error = router.connect(&spec).await.err().unwrap();
        assert_eq!(
            (error.class, error.code.as_str()),
            (ErrorClass::Config, "config_invalid")
        );
    }

    // ---- the connect, from real failures ------------------------------------

    #[tokio::test]
    async fn a_mock_broker_is_connected_to_and_speaks_for_kafka() {
        let broker = mock(itself, cluster()).await;
        let driver = connect(&plain_spec(broker.port)).await.unwrap();
        assert_eq!(driver.protocol().as_deref(), Some("kafka"));
        assert!(driver.route_ready(&out_route("r", json!({}))));
        driver.close().await;
        assert!(!driver.route_ready(&out_route("r", json!({}))));
    }

    #[tokio::test]
    async fn a_refused_connection_is_a_transient_network_failure() {
        let port = closed_port().await;
        let error = connect(&plain_spec(port)).await.err().unwrap();
        assert_eq!(error.class, ErrorClass::Transient);
        assert_eq!(error.code, "network");
        assert_eq!(error.scope, ErrorScope::Connection);
    }

    #[tokio::test]
    async fn a_forbidden_bootstrap_address_never_gets_a_connection() {
        let broker = mock(itself, cluster()).await;
        // Loopback is for Dev nodes only: the guard refuses it in Prod.
        let spec = spec_for(
            &[format!("127.0.0.1:{}", broker.port)],
            json!({}),
            json!({}),
            NodeEnvironment::Prod,
        );
        let error = connect(&spec).await.err().unwrap();
        assert_eq!(
            (error.class, error.code.as_str()),
            (ErrorClass::Config, "address_not_allowed")
        );
        assert_eq!(broker.accepted.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn a_name_that_does_not_resolve_is_transient() {
        let spec = spec_for(
            &["no-such-broker.invalid:9092".to_string()],
            json!({}),
            json!({}),
            NodeEnvironment::Dev,
        );
        let error = connect(&spec).await.err().unwrap();
        assert_eq!(
            (error.class, error.code.as_str()),
            (ErrorClass::Transient, "address_unresolved")
        );
    }

    #[tokio::test]
    async fn a_silent_broker_ends_at_the_connect_timeout() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let _hold = tokio::spawn(async move {
            let mut held = Vec::new();
            while let Ok((stream, _)) = listener.accept().await {
                held.push(stream);
            }
        });
        let started = std::time::Instant::now();
        let error = connect(&plain_spec(port)).await.err().unwrap();
        assert_eq!(
            (error.class, error.code.as_str()),
            (ErrorClass::Transient, "timeout")
        );
        assert!(started.elapsed() < Duration::from_secs(5));
    }

    #[tokio::test]
    async fn a_broker_that_hangs_up_on_the_first_bytes_is_a_protocol_mismatch() {
        // What a plain listener does with a TLS ClientHello, and the other way round.
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let _closer = tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                drop(stream);
            }
        });
        let error = connect(&plain_spec(port)).await.err().unwrap();
        assert_eq!(
            (error.class, error.code.as_str()),
            (ErrorClass::Config, "protocol")
        );
        let tls = spec_for(
            &[format!("127.0.0.1:{port}")],
            json!({}),
            json!({"mode": "server"}),
            NodeEnvironment::Dev,
        );
        let error = connect(&tls).await.err().unwrap();
        assert_eq!(
            (error.class, error.code.as_str()),
            (ErrorClass::Config, "protocol")
        );
    }

    #[tokio::test]
    async fn a_login_mechanism_without_a_password_is_a_refusal_of_the_configuration() {
        let broker = mock(itself, cluster()).await;
        let mut spec = plain_spec(broker.port);
        spec.auth = map(json!({"mechanism": "scram_sha_256", "username": "u"}));
        spec.secrets.clear();
        let error = connect(&spec).await.err().unwrap();
        assert_eq!(
            (error.class, error.code.as_str()),
            (ErrorClass::Config, "config_invalid")
        );
        assert_eq!(broker.accepted.load(Ordering::SeqCst), 0);
    }

    // ---- the TLS name -----------------------------------------------------

    /// A TLS server that records the server name of the first ClientHello,
    /// finishes the handshake and then says nothing.
    async fn tls_server(
        cert_name: &str,
    ) -> (u16, String, tokio::sync::oneshot::Receiver<Option<String>>) {
        let certified = rcgen::generate_simple_self_signed(vec![cert_name.to_string()]).unwrap();
        let cert_pem = certified.cert.pem();
        let key_pem = certified.signing_key.serialize_pem();
        let key = rustls::pki_types::PrivateKeyDer::try_from(
            rustls_pemfile::private_key(&mut key_pem.as_bytes())
                .unwrap()
                .unwrap()
                .secret_der()
                .to_vec(),
        )
        .unwrap();
        let certs: Vec<_> = rustls_pemfile::certs(&mut cert_pem.as_bytes())
            .collect::<Result<_, _>>()
            .unwrap();
        let config = Arc::new(
            rustls::ServerConfig::builder_with_provider(Arc::new(
                rustls::crypto::ring::default_provider(),
            ))
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(certs, key)
            .unwrap(),
        );
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let (tx, rx) = tokio::sync::oneshot::channel();
        tokio::spawn(async move {
            let (socket, _) = listener.accept().await.unwrap();
            let start =
                tokio_rustls::LazyConfigAcceptor::new(rustls::server::Acceptor::default(), socket)
                    .await
                    .unwrap();
            let _ = tx.send(start.client_hello().server_name().map(str::to_string));
            let _stream = start.into_stream(config).await;
            tokio::time::sleep(Duration::from_secs(5)).await;
        });
        (port, cert_pem, rx)
    }

    #[tokio::test]
    async fn without_a_configured_server_name_the_host_of_the_broker_is_sent() {
        let (port, cert_pem, sni) = tls_server("localhost").await;
        let spec = spec_for(
            &[format!("localhost:{port}")],
            json!({}),
            json!({"mode": "server", "ca_pem": cert_pem}),
            NodeEnvironment::Dev,
        );
        let error = connect(&spec).await.err().unwrap();
        // The handshake passed (the name matched), the silent broker timed out.
        assert_eq!(error.code, "timeout", "{error:?}");
        assert_eq!(sni.await.unwrap().as_deref(), Some("localhost"));
    }

    #[tokio::test]
    async fn a_configured_server_name_replaces_the_host_for_sni_and_verification() {
        let (port, cert_pem, sni) = tls_server("broker.internal.test").await;
        let spec = spec_for(
            &[format!("127.0.0.1:{port}")],
            json!({}),
            json!({"mode": "server", "ca_pem": cert_pem, "server_name": "broker.internal.test"}),
            NodeEnvironment::Dev,
        );
        let error = connect(&spec).await.err().unwrap();
        assert_eq!(error.code, "timeout", "{error:?}");
        assert_eq!(sni.await.unwrap().as_deref(), Some("broker.internal.test"));
    }

    #[tokio::test]
    async fn a_certificate_of_another_name_is_refused() {
        let (port, cert_pem, _sni) = tls_server("someone-else.test").await;
        let spec = spec_for(
            &[format!("localhost:{port}")],
            json!({}),
            json!({"mode": "server", "ca_pem": cert_pem}),
            NodeEnvironment::Dev,
        );
        let error = connect(&spec).await.err().unwrap();
        assert_eq!(
            (error.class, error.code.as_str()),
            (ErrorClass::Config, "tls_certificate")
        );
    }

    // ---- every broker of the metadata -------------------------------------

    #[tokio::test]
    async fn every_broker_the_metadata_names_is_connected_to() {
        let broker = mock(
            |port| {
                vec![
                    (1, "127.0.0.1".into(), i32::from(port)),
                    (2, "localhost".into(), i32::from(port)),
                ]
            },
            cluster(),
        )
        .await;
        let driver = connect(&plain_spec(broker.port)).await.unwrap();
        let before = broker.accepted.load(Ordering::SeqCst);
        assert_eq!(driver.check_endpoints().await, Ok(2));
        assert_eq!(broker.accepted.load(Ordering::SeqCst), before + 2);
    }

    #[tokio::test]
    async fn a_broker_that_cannot_be_reached_is_named_with_the_address_it_announced() {
        let dead = closed_port().await;
        let broker = mock(
            move |port| {
                vec![
                    (1, "127.0.0.1".into(), i32::from(port)),
                    (2, "127.0.0.1".into(), i32::from(dead)),
                ]
            },
            cluster(),
        )
        .await;
        let driver = connect(&plain_spec(broker.port)).await.unwrap();
        let fault = driver.check_endpoints().await.unwrap_err();
        assert_eq!(fault.endpoint, format!("127.0.0.1:{dead}"));
        assert_eq!(
            (fault.error.class, fault.error.code.as_str()),
            (ErrorClass::Transient, "network")
        );
    }

    #[tokio::test]
    async fn a_broker_from_the_metadata_goes_through_the_address_guard_too() {
        let broker = mock(
            |port| {
                vec![
                    (1, "127.0.0.1".into(), i32::from(port)),
                    // The cloud metadata address: refused in every environment.
                    (2, "169.254.169.254".into(), 9092),
                ]
            },
            cluster(),
        )
        .await;
        let driver = connect(&plain_spec(broker.port)).await.unwrap();
        let fault = driver.check_endpoints().await.unwrap_err();
        assert_eq!(fault.endpoint, "169.254.169.254:9092");
        assert_eq!(
            (fault.error.class, fault.error.code.as_str()),
            (ErrorClass::Config, "address_not_allowed")
        );
    }

    #[tokio::test]
    async fn a_broker_that_announces_a_name_that_does_not_resolve_is_transient() {
        let broker = mock(
            |port| {
                vec![
                    (1, "127.0.0.1".into(), i32::from(port)),
                    (2, "kafka-2.internal.invalid".into(), 9092),
                ]
            },
            cluster(),
        )
        .await;
        let driver = connect(&plain_spec(broker.port)).await.unwrap();
        let fault = driver.check_endpoints().await.unwrap_err();
        assert_eq!(fault.endpoint, "kafka-2.internal.invalid:9092");
        assert_eq!(fault.error.code, "address_unresolved");
    }

    // ---- places -----------------------------------------------------------

    #[tokio::test]
    async fn the_places_of_the_routes_are_checked_against_the_metadata() {
        let broker = mock(itself, cluster()).await;
        let driver = connect(&plain_spec(broker.port)).await.unwrap();
        let routes = vec![
            out_route("write-ok", json!({"topic": "orders"})),
            out_route("missing", json!({"topic": "nothing-here"})),
            out_route("no-write", json!({"topic": "readonly"})),
            out_route(
                "fixed-too-high",
                json!({"topic": "orders", "partitioner": "fixed", "partition": 3}),
            ),
            out_route(
                "fixed-ok",
                json!({"topic": "orders", "partitioner": "fixed", "partition": 2}),
            ),
            out_route("expression", json!({"partitioner": "round"})),
            out_route("read-ok", json!({"topics": ["orders", "readonly"]})),
            out_route(
                "read-missing",
                json!({"topics": ["orders", "nothing-here"]}),
            ),
            out_route(
                "too-many",
                json!({"topics": ["orders"], "max_partitions": 2}),
            ),
            out_route("unverified-out", json!({"topic": "unreported"})),
            out_route("unverified-in", json!({"topics": ["unreported"]})),
            out_route("invalid", json!({"topics": "orders"})),
        ];
        let found = driver.probe(&routes).await;
        let got: Vec<(String, String)> = found
            .iter()
            .map(|(id, state)| (id.clone(), code_of(state)))
            .collect();
        let expect = [
            ("write-ok", "Exists"),
            ("missing", "topic_not_found"),
            ("no-write", "topic_not_authorized"),
            ("fixed-too-high", "partition_not_found"),
            ("fixed-ok", "Exists"),
            ("read-ok", "Exists"),
            ("read-missing", "topic_not_found"),
            ("too-many", "too_many_partitions"),
            ("unverified-out", "ExistsRightsUnverified"),
            ("unverified-in", "ExistsRightsUnverified"),
            ("invalid", "config_invalid"),
        ]
        .map(|(id, code)| (id.to_string(), code.to_string()));
        assert_eq!(got, expect, "a route that names no topic has no entry");
        for (id, state) in &found {
            if let Err(e) = state {
                assert_eq!(e.scope, ErrorScope::Route, "{id}");
            }
        }
    }

    #[tokio::test]
    async fn a_probe_without_a_place_asks_the_broker_nothing() {
        let broker = mock(itself, cluster()).await;
        let driver = connect(&plain_spec(broker.port)).await.unwrap();
        broker.hang_metadata.store(true, Ordering::SeqCst);
        let found = driver
            .probe(&[out_route("expression", json!({"partitioner": "round"}))])
            .await;
        assert!(found.is_empty());
    }

    #[tokio::test]
    async fn a_probe_that_gets_no_answer_fails_every_route_alike() {
        let broker = mock(itself, cluster()).await;
        let driver = connect(&plain_spec(broker.port)).await.unwrap();
        broker.hang_metadata.store(true, Ordering::SeqCst);
        let found = driver
            .probe(&[
                out_route("a", json!({"topic": "orders"})),
                out_route("b", json!({"topics": ["orders"]})),
            ])
            .await;
        let codes: Vec<String> = found.iter().map(|(_, state)| code_of(state)).collect();
        assert_eq!(codes, ["timeout", "timeout"]);
    }

    // ---- hung connections are dropped -------------------------------------

    #[tokio::test]
    async fn a_request_that_times_out_drops_the_connections_to_the_brokers() {
        let broker = mock(itself, cluster()).await;
        let spec = plain_spec(broker.port);
        let settings =
            super::super::kafka::settings::KafkaSettings::parse(&spec.endpoint, &spec.auth)
                .unwrap();
        let connection = super::super::kafka::conn::Connection::open(&spec, &settings, false)
            .await
            .unwrap();
        let known = connection.brokers();
        assert_eq!(known.len(), 1);

        connection.connect_broker(&known[0]).await.unwrap();
        connection.connect_broker(&known[0]).await.unwrap();
        let accepted = broker.accepted.load(Ordering::SeqCst);
        assert_eq!(accepted, 2, "the pooled connection is shared");

        broker.hang_metadata.store(true, Ordering::SeqCst);
        let started = std::time::Instant::now();
        let failure = connection
            .topics(vec!["orders".to_string()])
            .await
            .unwrap_err();
        assert_eq!(failure, Failure::Net(NetFault::Timeout));
        assert!(started.elapsed() < Duration::from_secs(5));

        connection.connect_broker(&known[0]).await.unwrap();
        assert_eq!(
            broker.accepted.load(Ordering::SeqCst),
            accepted + 1,
            "the pooled connection was dropped, the next one is new"
        );
    }

    async fn open_connection(spec: &DriverSpec) -> super::super::kafka::conn::Connection {
        let settings =
            super::super::kafka::settings::KafkaSettings::parse(&spec.endpoint, &spec.auth)
                .unwrap();
        super::super::kafka::conn::Connection::open(spec, &settings, false)
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn a_metadata_question_that_hung_does_not_spoil_the_next_one() {
        let broker = mock(itself, cluster()).await;
        let connection = open_connection(&plain_spec(broker.port)).await;
        let accepted = broker.accepted.load(Ordering::SeqCst);

        broker.hang_metadata.store(true, Ordering::SeqCst);
        let failure = connection
            .topics(vec!["orders".to_string()])
            .await
            .unwrap_err();
        assert_eq!(failure, Failure::Net(NetFault::Timeout));

        // The broker answers again, but the connection the question hung on
        // never would: the next question must open another one.
        broker.hang_metadata.store(false, Ordering::SeqCst);
        let views = connection.topics(vec!["orders".to_string()]).await.unwrap();
        assert_eq!(views.len(), 1);
        assert_eq!(views[0].partitions, 3);
        assert_eq!(broker.accepted.load(Ordering::SeqCst), accepted + 1);
    }

    #[tokio::test]
    async fn closing_drops_the_metadata_connection_as_well() {
        let broker = mock(itself, cluster()).await;
        let connection = open_connection(&plain_spec(broker.port)).await;

        // Only the connection of the metadata questions is open.
        assert_eq!(connection.drop_connections("closed"), 1);
        assert_eq!(connection.drop_connections("closed"), 0);
    }

    #[tokio::test]
    async fn a_reset_after_a_working_connection_is_a_restarting_broker() {
        let good = mock(itself, cluster()).await;
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let hangup = listener.local_addr().unwrap().port();
        let _closer = tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                drop(stream);
            }
        });
        let factory = KafkaDriverFactory::new();

        let first = factory.connect(&plain_spec(hangup)).await.err().unwrap();
        assert_eq!(
            (first.class, first.code.as_str()),
            (ErrorClass::Config, "protocol")
        );

        // The same bridge connected once, then the broker went away.
        factory.connect(&plain_spec(good.port)).await.unwrap();
        let later = factory.connect(&plain_spec(hangup)).await.err().unwrap();
        assert_eq!(later.class, ErrorClass::Transient);
        assert_eq!(later.scope, ErrorScope::Connection);

        // Another bridge has no such history.
        let mut other = plain_spec(hangup);
        other.bridge_id = "bridge-2".into();
        let other = factory.connect(&other).await.err().unwrap();
        assert_eq!(
            (other.class, other.code.as_str()),
            (ErrorClass::Config, "protocol")
        );
    }

    #[test]
    fn the_root_cause_of_mixed_failures_does_not_depend_on_their_order() {
        // From the cause that matters most to the one that matters least.
        let by_priority = [
            Failure::SaslAuthenticationFailed,
            Failure::UnsupportedSaslMechanism,
            Failure::Net(NetFault::Certificate),
            Failure::Net(NetFault::Handshake),
            Failure::Protocol,
            Failure::AddressNotAllowed,
            Failure::TopicAuthorizationFailed,
        ];
        for (at, strong) in by_priority.iter().enumerate() {
            for weak in &by_priority[at + 1..] {
                for causes in [
                    vec![strong.clone(), weak.clone()],
                    vec![weak.clone(), strong.clone()],
                ] {
                    assert_eq!(Failure::Retried(causes).root_cause(), strong);
                }
            }
            // A cause a retry can fix never outranks one it cannot.
            for causes in [
                vec![Failure::Closed, strong.clone()],
                vec![strong.clone(), Failure::Closed],
            ] {
                assert_eq!(Failure::Retried(causes).root_cause(), strong);
            }
        }
        let nested = Failure::Retried(vec![
            Failure::Retried(vec![Failure::Protocol]),
            Failure::Retried(vec![Failure::SaslAuthenticationFailed]),
        ]);
        assert_eq!(nested.root_cause(), &Failure::SaslAuthenticationFailed);
        assert_eq!(
            Failure::Retried(vec![Failure::Closed, Failure::Net(NetFault::Timeout)]).root_cause(),
            &Failure::Closed,
            "without an unretryable cause the first one stands"
        );
    }

    #[tokio::test]
    async fn a_broker_without_metadata_v8_leaves_the_rights_unverified() {
        let broker = mock_speaking(5, itself, cluster()).await;
        let driver = connect(&plain_spec(broker.port)).await.unwrap();
        let accepted = broker.accepted.load(Ordering::SeqCst);

        let found = driver
            .probe(&[
                out_route("write", json!({"topic": "orders"})),
                out_route("read", json!({"topics": ["readonly"]})),
                out_route("missing", json!({"topic": "nothing-here"})),
            ])
            .await;

        let got: Vec<(String, String)> = found
            .iter()
            .map(|(id, state)| (id.clone(), code_of(state)))
            .collect();
        let expect = [
            ("write", "ExistsRightsUnverified"),
            ("read", "ExistsRightsUnverified"),
            ("missing", "topic_not_found"),
        ]
        .map(|(id, code)| (id.to_string(), code.to_string()));
        assert_eq!(got, expect);
        assert_eq!(
            broker.accepted.load(Ordering::SeqCst),
            accepted,
            "a request that could not be written is not a broken connection"
        );
    }

    #[test]
    fn a_broker_is_named_by_its_address_only_when_that_looks_like_one() {
        let broker = |id: i32, host: &str, port: i32| rskafka::client::BrokerInfo {
            id,
            host: host.to_string(),
            port,
        };
        assert_eq!(
            broker_label(&broker(1, "kafka-1.internal", 9092)),
            "kafka-1.internal:9092"
        );
        assert_eq!(broker_label(&broker(1, "::1", 9092)), "[::1]:9092");
        for bad in [
            broker(2, "host\nwith a break", 9092),
            broker(3, "kafka-1.internal", 70000),
            broker(4, &"a".repeat(300), 9092),
        ] {
            assert_eq!(broker_label(&bad), format!("id:{}", bad.id));
        }
    }

    #[tokio::test]
    async fn a_malformed_advertised_address_is_a_name_that_does_not_resolve() {
        let broker = mock(
            |port| {
                vec![
                    (1, "127.0.0.1".into(), i32::from(port)),
                    (2, "127.0.0.1".into(), 70000),
                ]
            },
            cluster(),
        )
        .await;
        let driver = connect(&plain_spec(broker.port)).await.unwrap();
        let fault = driver.check_endpoints().await.unwrap_err();
        assert_eq!(fault.endpoint, "id:2", "the text is not echoed");
        assert_eq!(
            (fault.error.class, fault.error.code.as_str()),
            (ErrorClass::Transient, "address_unresolved")
        );
    }

    #[tokio::test]
    async fn the_brokers_of_a_large_cluster_are_waited_for_at_the_same_time() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let silent = listener.local_addr().unwrap().port();
        let _hold = tokio::spawn(async move {
            let mut held = Vec::new();
            while let Ok((stream, _)) = listener.accept().await {
                held.push(stream);
            }
        });
        let broker = mock(
            move |_| {
                (1..=10)
                    .map(|id| (id, "127.0.0.1".to_string(), i32::from(silent)))
                    .collect()
            },
            cluster(),
        )
        .await;
        let driver = connect(&plain_spec(broker.port)).await.unwrap();

        let started = std::time::Instant::now();
        let fault = driver.check_endpoints().await.unwrap_err();

        // Ten brokers that never answer cost one connect limit (1 s), not one
        // per group of eight.
        assert!(started.elapsed() < Duration::from_millis(1800));
        assert_eq!(fault.endpoint, format!("127.0.0.1:{silent}"));
        assert_eq!(fault.error.code, "timeout");
    }

    // ---- the driver before receiving exists ----------------------------------

    #[tokio::test]
    async fn the_in_route_calls_say_they_are_not_ready() {
        let broker = mock(itself, cluster()).await;
        let driver = connect(&plain_spec(broker.port)).await.unwrap();
        let r = out_route("r", json!({"topic": "orders"}));
        let limits = super::super::driver::ReceiveLimits {
            max_messages: 1,
            max_bytes: 1,
            wait: Duration::from_millis(1),
        };
        let error = driver.receive(&r, limits).await.unwrap_err();
        assert_eq!(
            (error.class, error.code.as_str(), error.scope),
            (ErrorClass::Config, "kafka_not_ready", ErrorScope::Route)
        );
        assert!(driver.ack(&r, &[]).await.is_ok());
    }

    // ---- the connection test ----------------------------------------------

    fn test_config(
        port: u16,
        routes: Vec<super::super::model::BridgeRoute>,
    ) -> super::super::model::BridgeConfig {
        let mut cfg = config(
            json!({"hosts": [format!("127.0.0.1:{port}")], "connect_timeout_ms": 1000, "request_timeout_ms": 1000}),
            routes,
        );
        cfg.environment = "dev".into();
        cfg
    }

    async fn run_test(cfg: &super::super::model::BridgeConfig) -> Vec<test_connection::TestStep> {
        test_connection::run(
            Arc::new(KafkaDriverFactory::new()),
            NodeEnvironment::Dev,
            "bridge-1",
            cfg,
            BTreeMap::new(),
        )
        .await
    }

    fn step<'a>(
        steps: &'a [test_connection::TestStep],
        name: &str,
    ) -> &'a test_connection::TestStep {
        steps.iter().find(|s| s.step == name).unwrap()
    }

    #[tokio::test]
    async fn the_connection_test_counts_the_brokers_and_checks_the_places() {
        let broker = mock(
            |port| {
                vec![
                    (1, "127.0.0.1".into(), i32::from(port)),
                    (2, "localhost".into(), i32::from(port)),
                ]
            },
            cluster(),
        )
        .await;
        let routes = vec![
            uuid_route(RouteDirection::Out, json!({"topic": "orders"})),
            uuid_route(RouteDirection::In, json!({"topics": ["unreported"]})),
        ];
        let steps = run_test(&test_config(broker.port, routes)).await;
        assert!(steps.iter().all(|s| s.ok), "{steps:?}");
        assert_eq!(step(&steps, "connect").detail, "brokers=2");
        assert_eq!(step(&steps, "places").detail, "places=2 rights=unverified");
    }

    #[tokio::test]
    async fn the_connection_test_names_the_broker_with_a_bad_advertised_address() {
        let dead = closed_port().await;
        let broker = mock(
            move |port| {
                vec![
                    (1, "127.0.0.1".into(), i32::from(port)),
                    (2, "127.0.0.1".into(), i32::from(dead)),
                ]
            },
            cluster(),
        )
        .await;
        let steps = run_test(&test_config(broker.port, Vec::new())).await;
        let connect = step(&steps, "connect");
        assert!(!connect.ok);
        assert_eq!(
            (connect.message_code, connect.hint_code),
            ("connect_failed", "check_server")
        );
        assert_eq!(connect.detail, format!("broker=127.0.0.1:{dead}"));
        assert_eq!(step(&steps, "places").message_code, "skipped");
    }

    #[tokio::test]
    async fn the_connection_test_maps_the_places_of_kafka() {
        let broker = mock(itself, cluster()).await;
        let cases = [
            (
                json!({"topic": "nothing-here"}),
                RouteDirection::Out,
                "place_missing",
            ),
            (
                json!({"topic": "orders", "partitioner": "fixed", "partition": 9}),
                RouteDirection::Out,
                "place_missing",
            ),
            (
                json!({"topic": "readonly"}),
                RouteDirection::Out,
                "place_refused",
            ),
            (
                json!({"topics": ["orders"], "max_partitions": 1}),
                RouteDirection::In,
                "config_invalid",
            ),
        ];
        for (external, direction, expected) in cases {
            let steps = run_test(&test_config(
                broker.port,
                vec![uuid_route(direction, external.clone())],
            ))
            .await;
            let places = step(&steps, "places");
            assert!(!places.ok, "{external}");
            assert_eq!(places.message_code, expected, "{external}");
            assert!(places.detail.starts_with("route="), "{}", places.detail);
        }
    }

    #[tokio::test]
    async fn the_place_of_an_out_route_with_a_destination_is_not_checked() {
        let broker = mock(itself, cluster()).await;
        let mut out = uuid_route(RouteDirection::Out, json!({"topic": "nothing-here"}));
        out.mapping = json!({"destination": {"cel": "'q3'"}});
        let steps = run_test(&test_config(broker.port, vec![out])).await;
        assert!(steps.iter().all(|s| s.ok), "{steps:?}");
        assert_eq!(step(&steps, "places").detail, "none");
    }

    #[tokio::test]
    async fn a_forbidden_bootstrap_address_stops_the_test_at_the_address_step() {
        let steps = test_connection::run(
            Arc::new(KafkaDriverFactory::new()),
            NodeEnvironment::Prod,
            "bridge-1",
            &test_config(9092, Vec::new()),
            BTreeMap::new(),
        )
        .await;
        let address = step(&steps, "address");
        assert_eq!(address.message_code, "address_not_allowed");
        assert_eq!(step(&steps, "connect").message_code, "skipped");
    }

    // ---- produce on the wire ------------------------------------------------

    fn wire_message(value: &str) -> OutMessage {
        OutMessage {
            destination: None,
            key: None,
            partition: 0,
            headers: vec![(
                "tf-msg-id".to_string(),
                bytes::Bytes::from_static(b"n/t/0/1"),
            )],
            payload: bytes::Bytes::from(value.to_string()),
            content_type: Some("text/plain".to_string()),
            correlation_id: None,
            msg_id: "n/t/0/1".to_string(),
        }
    }

    fn orders_route() -> DriverRoute {
        out_route("r", json!({"topic": "orders"}))
    }

    #[tokio::test]
    async fn a_produce_is_answered_by_the_wire_and_a_refused_batch_leaves_the_connection_alone() {
        let broker = mock(itself, cluster()).await;
        let driver = connect(&plain_spec(broker.port)).await.unwrap();
        let sent = driver
            .send(&orders_route(), vec![wire_message("a")])
            .await
            .unwrap();
        assert_eq!(sent, vec![SendOutcome::Delivered]);
        assert_eq!(broker.produced.load(Ordering::SeqCst), 1);

        // MESSAGE_TOO_LARGE for the only record: permanent, and nothing about
        // the connection is wrong.
        let connections = broker.accepted.load(Ordering::SeqCst);
        broker.produce_answer.store(10, Ordering::SeqCst);
        let sent = driver
            .send(&orders_route(), vec![wire_message("b")])
            .await
            .unwrap();
        assert_eq!(
            sent,
            vec![SendOutcome::Permanent(
                PERMANENT_MESSAGE_TOO_LARGE.to_string()
            )]
        );
        assert_eq!(broker.accepted.load(Ordering::SeqCst), connections);

        // NOT_LEADER_OR_FOLLOWER: the pump retries in order.
        broker.produce_answer.store(6, Ordering::SeqCst);
        let sent = driver
            .send(&orders_route(), vec![wire_message("c")])
            .await
            .unwrap();
        assert_eq!(sent, vec![SendOutcome::Retry("not_leader".to_string())]);

        // TOPIC_AUTHORIZATION_FAILED for the topic of the route is a fault of the route.
        broker.produce_answer.store(29, Ordering::SeqCst);
        let error = driver
            .send(&orders_route(), vec![wire_message("d")])
            .await
            .unwrap_err();
        assert_eq!(
            (error.scope, error.code.as_str()),
            (ErrorScope::Route, "topic_not_authorized")
        );
        broker.produce_answer.store(0, Ordering::SeqCst);
        let sent = driver
            .send(&orders_route(), vec![wire_message("e")])
            .await
            .unwrap();
        assert_eq!(sent, vec![SendOutcome::Delivered]);
        driver.close().await;
    }

    #[tokio::test]
    async fn a_produce_without_an_answer_times_out_and_the_next_one_gets_a_new_connection() {
        let broker = mock(itself, cluster()).await;
        let driver = connect(&plain_spec(broker.port)).await.unwrap();
        let sent = driver
            .send(&orders_route(), vec![wire_message("a")])
            .await
            .unwrap();
        assert_eq!(sent, vec![SendOutcome::Delivered]);
        let connections = broker.accepted.load(Ordering::SeqCst);

        broker.produce_answer.store(HANG, Ordering::SeqCst);
        let started = std::time::Instant::now();
        let error = driver
            .send(&orders_route(), vec![wire_message("b")])
            .await
            .unwrap_err();
        assert_eq!(
            (error.class, error.scope, error.code.as_str()),
            (ErrorClass::Transient, ErrorScope::Connection, "timeout")
        );
        assert!(started.elapsed() < Duration::from_secs(5));

        // The mock holds the old connection stuck on the request it never
        // answered: only a new connection can be answered.
        broker.produce_answer.store(0, Ordering::SeqCst);
        let sent = driver
            .send(&orders_route(), vec![wire_message("c")])
            .await
            .unwrap();
        assert_eq!(sent, vec![SendOutcome::Delivered]);
        assert!(broker.accepted.load(Ordering::SeqCst) > connections);
        driver.close().await;
    }

    #[tokio::test]
    async fn a_throttled_produce_is_stored_once_and_the_next_one_waits() {
        let broker = mock(itself, cluster()).await;
        // The broker took the records and says: slow down (KIP-219).
        broker.produce_throttle.store(300, Ordering::SeqCst);
        let driver = connect(&plain_spec(broker.port)).await.unwrap();
        let sent = driver
            .send(&orders_route(), vec![wire_message("a")])
            .await
            .unwrap();
        assert_eq!(sent, vec![SendOutcome::Delivered]);

        // The throttle is kept for the next produce of the partition.
        let started = std::time::Instant::now();
        driver
            .send(&orders_route(), vec![wire_message("b")])
            .await
            .unwrap();
        assert!(started.elapsed() >= Duration::from_millis(200));

        // Long enough for a resend after a throttle (patch P11).
        tokio::time::sleep(Duration::from_millis(700)).await;
        assert_eq!(broker.produced.load(Ordering::SeqCst), 2);
        driver.close().await;
    }

    #[tokio::test]
    async fn a_hung_leader_does_not_take_the_requests_of_another_broker_with_it() {
        let (la, lb) = (
            TcpListener::bind("127.0.0.1:0").await.unwrap(),
            TcpListener::bind("127.0.0.1:0").await.unwrap(),
        );
        let brokers = vec![
            (
                1,
                "127.0.0.1".to_string(),
                i32::from(la.local_addr().unwrap().port()),
            ),
            (
                2,
                "127.0.0.1".to_string(),
                i32::from(lb.local_addr().unwrap().port()),
            ),
        ];
        let topics = vec![topic("orders", 2, READ | WRITE | DESCRIBE)];
        // Partition 0 is led by broker 1, partition 1 by broker 2.
        let a = serve(la, brokers.clone(), topics.clone(), 8);
        let b = serve(lb, brokers, topics, 8);
        let mut spec = plain_spec(a.port);
        spec.endpoint.insert("batch_bytes".into(), json!(1024));
        let driver = connect(&spec).await.unwrap();

        // Broker 1 never answers. Broker 2 answers slowly: its second request
        // is still in flight when the first group times out (1 s).
        a.produce_answer.store(HANG, Ordering::SeqCst);
        b.produce_delay.store(700, Ordering::SeqCst);
        let big = |n: u8| {
            let mut m = wire_message(&"x".repeat(1000));
            m.partition = i32::from(n);
            m
        };
        let sent = driver
            .send(
                &out_route("r", json!({"topic": "orders"})),
                vec![big(0), big(1), big(1)],
            )
            .await
            .unwrap();
        assert_eq!(
            sent,
            vec![
                SendOutcome::Transient("timeout".to_string()),
                SendOutcome::Delivered,
                SendOutcome::Delivered
            ]
        );
        assert_eq!(b.produced.load(Ordering::SeqCst), 2);
        driver.close().await;
    }
}

// =============================================================================
// Out routes against a scripted cluster (wave K3)
// =============================================================================

mod out_routes {
    use std::collections::{BTreeMap, HashMap, VecDeque};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    use async_trait::async_trait;
    use bytes::Bytes;
    use parking_lot::Mutex;
    use rskafka::client::partition::Compression;
    use rskafka::record::Record;
    use serde_json::{json, Value};

    use super::super::driver::{
        DriverError, DriverRoute, ErrorClass, ErrorScope, OutMessage, SendOutcome,
    };
    use super::super::kafka::conn::TopicView;
    use super::super::kafka::errors::{
        PERMANENT_INVALID_RECORD, PERMANENT_INVALID_TOPIC_NAME, PERMANENT_MESSAGE_TOO_LARGE,
        PERMANENT_PARTITION_NOT_FOUND, PERMANENT_RECORD_LIST_TOO_LARGE,
        PERMANENT_TOPIC_NOT_AUTHORIZED, PERMANENT_TOPIC_NOT_FOUND,
    };
    use super::super::kafka::murmur2::partition_for_key;
    use super::super::kafka::out::{Cluster, OutLimits, OutState, NEGATIVE_TTL};
    use super::super::kafka::Failure;
    use super::super::net::NetFault;

    /// One request the cluster took: where it went and the records of it.
    #[derive(Debug, Clone)]
    struct Request {
        topic: String,
        partition: i32,
        records: Vec<Record>,
    }

    impl Request {
        fn values(&self) -> Vec<String> {
            self.records
                .iter()
                .map(|r| String::from_utf8(r.value.clone().unwrap()).unwrap())
                .collect()
        }
    }

    /// A cluster that knows some topics, takes what it is sent and fails as
    /// told: a request with a record whose value is in `poison` is refused as
    /// `MessageTooLarge`, a request over `max_bytes` as `RecordListTooLarge`,
    /// and `scripted` decides the answers of a partition first (`None` is a
    /// request that goes through).
    #[derive(Default)]
    struct Fake {
        topics: Mutex<HashMap<String, usize>>,
        denied: Mutex<Vec<String>>,
        poison: Mutex<Vec<String>>,
        /// What the broker says of a request with poison (default: too large).
        poison_failure: Mutex<Option<Failure>>,
        max_bytes: Mutex<Option<usize>>,
        scripted: Mutex<HashMap<i32, VecDeque<Option<Failure>>>>,
        metadata_failure: Mutex<Option<Failure>>,
        accepted: Mutex<Vec<Request>>,
        refused: AtomicUsize,
        asked: Mutex<Vec<Vec<String>>>,
        in_flight: Mutex<HashMap<i32, usize>>,
        most_in_a_partition: AtomicUsize,
        in_flight_all: AtomicUsize,
        most_in_all: AtomicUsize,
    }

    impl Fake {
        fn with(topics: &[(&str, usize)]) -> Self {
            let fake = Self::default();
            *fake.topics.lock() = topics.iter().map(|(t, n)| (t.to_string(), *n)).collect();
            fake
        }

        fn poison(&self, values: &[&str]) {
            *self.poison.lock() = values.iter().map(|v| v.to_string()).collect();
        }

        fn script(&self, partition: i32, answers: Vec<Option<Failure>>) {
            self.scripted.lock().insert(partition, answers.into());
        }

        fn metadata_requests(&self) -> usize {
            self.asked.lock().len()
        }

        /// The values of every request taken for one partition, in order.
        fn log(&self, partition: i32) -> Vec<String> {
            self.requests_to(partition).into_iter().flatten().collect()
        }

        fn requests_to(&self, partition: i32) -> Vec<Vec<String>> {
            self.accepted
                .lock()
                .iter()
                .filter(|r| r.partition == partition)
                .map(Request::values)
                .collect()
        }

        /// Requests the cluster saw in all, taken or refused.
        fn requests(&self) -> usize {
            self.accepted.lock().len() + self.refused.load(Ordering::SeqCst)
        }

        fn answer(&self, partition: i32, records: &[Record]) -> Result<(), Failure> {
            if let Some(Some(failure)) = self
                .scripted
                .lock()
                .get_mut(&partition)
                .and_then(VecDeque::pop_front)
            {
                return Err(failure);
            }
            let poison = self.poison.lock();
            let poisoned = records.iter().any(|r| {
                poison
                    .iter()
                    .any(|p| r.value.as_deref() == Some(p.as_bytes()))
            });
            if poisoned {
                // The way rskafka reports it: inside the retry nesting.
                let cause = self
                    .poison_failure
                    .lock()
                    .clone()
                    .unwrap_or(Failure::MessageTooLarge);
                return Err(Failure::Retried(vec![cause]));
            }
            if let Some(max) = *self.max_bytes.lock() {
                if records.iter().map(Record::approximate_size).sum::<usize>() > max {
                    return Err(Failure::RecordListTooLarge);
                }
            }
            Ok(())
        }
    }

    #[async_trait]
    impl Cluster for Fake {
        async fn topics(&self, topics: Vec<String>) -> Result<Vec<TopicView>, Failure> {
            self.asked.lock().push(topics.clone());
            if let Some(failure) = self.metadata_failure.lock().clone() {
                return Err(failure);
            }
            Ok(topics
                .into_iter()
                .map(|topic| {
                    let partitions = self.topics.lock().get(&topic).copied().unwrap_or(0);
                    let failure = if self.denied.lock().contains(&topic) {
                        Some(Failure::TopicAuthorizationFailed)
                    } else if partitions == 0 {
                        Some(Failure::UnknownTopicOrPartition)
                    } else {
                        None
                    };
                    TopicView {
                        topic,
                        failure,
                        partitions,
                        rights: None,
                    }
                })
                .collect())
        }

        async fn produce(
            &self,
            topic: &str,
            partition: i32,
            records: Vec<Record>,
            _compression: Compression,
        ) -> Result<(), Failure> {
            let mine = {
                let mut flying = self.in_flight.lock();
                let count = flying.entry(partition).or_default();
                *count += 1;
                *count
            };
            self.most_in_a_partition.fetch_max(mine, Ordering::SeqCst);
            let all = self.in_flight_all.fetch_add(1, Ordering::SeqCst) + 1;
            self.most_in_all.fetch_max(all, Ordering::SeqCst);
            // Let the other groups run: they must not be waiting for this one.
            tokio::task::yield_now().await;
            *self.in_flight.lock().get_mut(&partition).unwrap() -= 1;
            self.in_flight_all.fetch_sub(1, Ordering::SeqCst);

            let result = self.answer(partition, &records);
            match &result {
                Ok(()) => self.accepted.lock().push(Request {
                    topic: topic.to_string(),
                    partition,
                    records,
                }),
                Err(_) => {
                    self.refused.fetch_add(1, Ordering::SeqCst);
                }
            }
            result
        }
    }

    fn state(batch_bytes: usize) -> OutState {
        OutState::new(OutLimits {
            compression: Compression::NoCompression,
            batch_bytes,
            metadata_refresh: Duration::from_secs(60),
        })
    }

    fn route(external: Value) -> DriverRoute {
        DriverRoute {
            route_id: "route".to_string(),
            external,
        }
    }

    fn fixed_topic(topic: &str) -> DriverRoute {
        route(json!({"topic": topic}))
    }

    /// A route whose topics come from the destination expression.
    fn expression_route() -> DriverRoute {
        route(json!({"topic": ""}))
    }

    fn message(value: &str) -> OutMessage {
        OutMessage {
            destination: None,
            key: None,
            partition: 0,
            headers: Vec::new(),
            payload: Bytes::from(value.to_string()),
            content_type: None,
            correlation_id: None,
            msg_id: format!("n/t/0/{value}"),
        }
    }

    fn keyed(key: &str, value: &str) -> OutMessage {
        OutMessage {
            key: Some(Bytes::from(key.to_string())),
            ..message(value)
        }
    }

    fn on(partition: i32, value: &str) -> OutMessage {
        OutMessage {
            partition,
            ..message(value)
        }
    }

    fn to(topic: &str, value: &str) -> OutMessage {
        OutMessage {
            destination: Some(topic.to_string()),
            ..message(value)
        }
    }

    /// `m000`, `m001`, ...: values that sort in the order they are sent.
    fn numbered(range: std::ops::Range<usize>) -> Vec<String> {
        range.map(|n| format!("m{n:03}")).collect()
    }

    /// A value of 100 bytes.
    fn hundred(n: usize) -> String {
        format!("{n:03}{}", "x".repeat(97))
    }

    fn batch(values: &[String]) -> Vec<OutMessage> {
        values.iter().map(|v| message(v)).collect()
    }

    fn all_delivered(count: usize) -> Vec<SendOutcome> {
        vec![SendOutcome::Delivered; count]
    }

    fn retry(code: &str) -> SendOutcome {
        SendOutcome::Retry(code.to_string())
    }

    fn permanent(text: &str) -> SendOutcome {
        SendOutcome::Permanent(text.to_string())
    }

    // ---- partitioning -----------------------------------------------------

    #[tokio::test]
    async fn a_key_goes_to_the_partition_the_java_client_picks() {
        let fake = Fake::with(&[("orders", 6)]);
        let keys = [
            "a",
            "order-17",
            "",
            "a-much-longer-key-of-sixty-bytes-0123456789-0123456789-0123",
        ];
        let messages: Vec<_> = keys
            .iter()
            .enumerate()
            .map(|(n, k)| keyed(k, &format!("v{n}")))
            .collect();
        let out = state(1_000_000)
            .send(&fake, &fixed_topic("orders"), messages)
            .await
            .unwrap();
        assert_eq!(out, all_delivered(keys.len()));
        for (n, key) in keys.iter().enumerate() {
            let partition = partition_for_key(key.as_bytes(), 6).unwrap() as i32;
            assert_eq!(
                fake.log(partition)
                    .iter()
                    .filter(|v| **v == format!("v{n}"))
                    .count(),
                1,
                "key {key:?} must be on partition {partition}"
            );
        }
    }

    #[tokio::test]
    async fn a_message_without_a_key_keeps_the_partition_of_the_source_modulo_the_count() {
        let fake = Fake::with(&[("orders", 3)]);
        let out = state(1_000_000)
            .send(
                &fake,
                &fixed_topic("orders"),
                vec![on(0, "p0"), on(1, "p1"), on(2, "p2"), on(7, "p7")],
            )
            .await
            .unwrap();
        assert_eq!(out, all_delivered(4));
        assert_eq!(fake.log(0), ["p0"]);
        assert_eq!(fake.log(1), ["p1", "p7"]);
        assert_eq!(fake.log(2), ["p2"]);
    }

    #[tokio::test]
    async fn an_empty_key_is_hashed_and_an_empty_payload_is_a_record() {
        let fake = Fake::with(&[("orders", 5)]);
        let out = state(1_000_000)
            .send(&fake, &fixed_topic("orders"), vec![keyed("", "")])
            .await
            .unwrap();
        assert_eq!(out, all_delivered(1));
        let accepted = fake.accepted.lock();
        // A key that is present but empty is a key: the hash of nothing, not
        // the partition of the source.
        assert_eq!(
            accepted[0].partition,
            partition_for_key(b"", 5).unwrap() as i32
        );
        assert_eq!(accepted[0].records[0].key.as_deref(), Some(&b""[..]));
        assert_eq!(accepted[0].records[0].value.as_deref(), Some(&b""[..]));
    }

    #[tokio::test]
    async fn the_round_partitioner_sticks_to_a_partition_for_a_batch_and_moves_on() {
        let fake = Fake::with(&[("orders", 3)]);
        let out = state(1_000_000);
        let round = route(json!({"topic": "orders", "partitioner": "round"}));
        for turn in 0..4usize {
            let values = numbered(turn * 3..turn * 3 + 3);
            out.send(&fake, &round, batch(&values)).await.unwrap();
            let partition = (turn % 3) as i32;
            assert_eq!(
                fake.log(partition).len(),
                3 * (turn / 3 + 1),
                "batch {turn} sticks to partition {partition}"
            );
        }
        // Each batch was one request.
        assert_eq!(fake.requests(), 4);
    }

    #[tokio::test]
    async fn the_fixed_partitioner_uses_the_partition_of_the_route_or_fails_the_route() {
        let fake = Fake::with(&[("orders", 3)]);
        let out = state(1_000_000);
        let fixed = |partition: u32| {
            route(json!({"topic": "orders", "partitioner": "fixed", "partition": partition}))
        };
        let delivered = out
            .send(&fake, &fixed(2), vec![keyed("k", "a"), message("b")])
            .await
            .unwrap();
        assert_eq!(delivered, all_delivered(2));
        assert_eq!(fake.log(2), ["a", "b"]);

        let error = out
            .send(&fake, &fixed(3), vec![message("c")])
            .await
            .unwrap_err();
        assert_eq!(
            (error.class, error.scope, error.code.as_str()),
            (ErrorClass::Config, ErrorScope::Route, "partition_not_found")
        );
    }

    // ---- grouping -----------------------------------------------------------

    #[tokio::test]
    async fn the_messages_of_a_partition_keep_their_order_and_the_groups_run_side_by_side() {
        let fake = Fake::with(&[("orders", 4)]);
        let values = numbered(0..40);
        let messages: Vec<_> = values
            .iter()
            .enumerate()
            .map(|(n, v)| keyed(&format!("key-{}", n % 7), v))
            .collect();
        let out = state(1_000_000)
            .send(&fake, &fixed_topic("orders"), messages)
            .await
            .unwrap();
        assert_eq!(out, all_delivered(40));
        let mut seen = 0;
        for partition in 0..4 {
            let log = fake.log(partition);
            let mut sorted = log.clone();
            sorted.sort();
            assert_eq!(log, sorted, "partition {partition} is in the order sent");
            assert_eq!(
                fake.requests_to(partition).len(),
                usize::from(!log.is_empty()),
                "one request for the group of partition {partition}"
            );
            seen += log.len();
        }
        assert_eq!(seen, 40);
        assert!(fake.most_in_all.load(Ordering::SeqCst) > 1);
    }

    #[tokio::test]
    async fn a_group_is_cut_into_requests_of_batch_bytes_and_sent_one_at_a_time() {
        let fake = Fake::with(&[("orders", 2)]);
        // Three values of 100 bytes fit in 350, a fourth does not.
        let values: Vec<String> = (0..7).map(hundred).collect();
        let out = state(500)
            .send(
                &fake,
                &route(json!({"topic": "orders", "partitioner": "fixed", "partition": 1})),
                batch(&values),
            )
            .await
            .unwrap();
        assert_eq!(out, all_delivered(7));
        let sizes: Vec<usize> = fake.requests_to(1).iter().map(Vec::len).collect();
        assert_eq!(sizes, [3, 3, 1]);
        assert_eq!(fake.log(1), values);
        assert_eq!(fake.most_in_a_partition.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn a_message_larger_than_batch_bytes_goes_in_a_request_of_its_own() {
        let fake = Fake::with(&[("orders", 1)]);
        let big = "b".repeat(500);
        let out = state(100)
            .send(
                &fake,
                &fixed_topic("orders"),
                vec![message("small-0"), message(&big), message("small-1")],
            )
            .await
            .unwrap();
        assert_eq!(out, all_delivered(3));
        let sizes: Vec<usize> = fake.requests_to(0).iter().map(Vec::len).collect();
        assert_eq!(sizes, [1, 1, 1]);
    }

    #[tokio::test]
    async fn the_failure_of_a_request_stops_its_group_and_leaves_the_others_alone() {
        let fake = Fake::with(&[("orders", 2)]);
        // Two values per request: three requests for each partition. The
        // second request of partition 0 fails.
        let messages: Vec<OutMessage> = (0..12)
            .map(|n| on(i32::from(n % 2 == 1), &hundred(n)))
            .collect();
        fake.script(0, vec![None, Some(Failure::NotLeaderOrFollower)]);
        let out = state(400)
            .send(&fake, &fixed_topic("orders"), messages)
            .await
            .unwrap();
        for (n, outcome) in out.iter().enumerate() {
            // Partition 0 holds the even numbers: its first two messages are
            // taken, the other four come back in order.
            let expected = if n % 2 == 0 && n >= 4 {
                retry("not_leader")
            } else {
                SendOutcome::Delivered
            };
            assert_eq!(*outcome, expected, "message {n}");
        }
        assert_eq!(fake.log(0), [hundred(0), hundred(2)]);
        assert_eq!(fake.log(1).len(), 6);
        // The third request of partition 0 was never sent.
        assert_eq!(fake.requests(), 3 + 2);
    }

    // ---- bisection ----------------------------------------------------------

    fn permanent_at(out: &[SendOutcome], positions: &[usize]) {
        for (n, outcome) in out.iter().enumerate() {
            if positions.contains(&n) {
                assert_eq!(
                    *outcome,
                    permanent(PERMANENT_MESSAGE_TOO_LARGE),
                    "message {n}"
                );
            } else {
                assert_eq!(*outcome, SendOutcome::Delivered, "message {n}");
            }
        }
    }

    fn ceil_log2(n: usize) -> usize {
        (usize::BITS - (n.max(1) - 1).leading_zeros()) as usize
    }

    #[tokio::test]
    async fn one_poisoned_record_is_found_wherever_it_is_and_its_successors_are_delivered() {
        for n in [1usize, 2, 3, 8, 16, 33] {
            for position in [0, n / 2, n - 1] {
                let fake = Fake::with(&[("orders", 1)]);
                let values = numbered(0..n);
                fake.poison(&[&values[position]]);
                let out = state(1_000_000)
                    .send(&fake, &fixed_topic("orders"), batch(&values))
                    .await
                    .unwrap();
                permanent_at(&out, &[position]);
                // Everything but the poison is in the log once and in order.
                let expected: Vec<String> = values
                    .iter()
                    .enumerate()
                    .filter(|(m, _)| *m != position)
                    .map(|(_, v)| v.clone())
                    .collect();
                assert_eq!(fake.log(0), expected, "n={n} poison at {position}");
                assert!(
                    fake.requests() <= 2 * ceil_log2(n) + 1,
                    "n={n}: {} requests",
                    fake.requests()
                );
            }
        }
    }

    #[tokio::test]
    async fn two_poisoned_records_and_a_batch_of_only_poison_are_settled() {
        let fake = Fake::with(&[("orders", 1)]);
        let values = numbered(0..10);
        fake.poison(&[&values[1], &values[8]]);
        let out = state(1_000_000)
            .send(&fake, &fixed_topic("orders"), batch(&values))
            .await
            .unwrap();
        permanent_at(&out, &[1, 8]);
        assert_eq!(fake.log(0).len(), 8);
        assert!(fake.requests() <= 2 * (2 * ceil_log2(10) + 1));

        let all = Fake::with(&[("orders", 1)]);
        all.poison(&values.iter().map(String::as_str).collect::<Vec<_>>());
        let out = state(1_000_000)
            .send(&all, &fixed_topic("orders"), batch(&values))
            .await
            .unwrap();
        assert_eq!(out, vec![permanent(PERMANENT_MESSAGE_TOO_LARGE); 10]);
        assert!(all.log(0).is_empty());
    }

    #[tokio::test]
    async fn a_poison_in_the_second_request_of_a_group_does_not_hold_back_the_third() {
        let fake = Fake::with(&[("orders", 1)]);
        let values: Vec<String> = (0..6).map(hundred).collect();
        fake.poison(&[&values[3]]);
        let out = state(400)
            .send(&fake, &fixed_topic("orders"), batch(&values))
            .await
            .unwrap();
        permanent_at(&out, &[3]);
        assert_eq!(
            fake.requests_to(0),
            [
                vec![hundred(0), hundred(1)],
                vec![hundred(2)],
                vec![hundred(4), hundred(5)],
            ]
        );
    }

    #[tokio::test]
    async fn a_batch_that_is_too_large_only_as_a_whole_is_halved_until_it_fits() {
        let fake = Fake::with(&[("orders", 1)]);
        *fake.max_bytes.lock() = Some(1_000);
        let values: Vec<String> = (0..20).map(hundred).collect();
        // 2000 bytes in one request is over the limit of the broker, while
        // batch_bytes is larger than that limit, as the plan says it may be.
        let out = state(10_000)
            .send(&fake, &fixed_topic("orders"), batch(&values))
            .await
            .unwrap();
        assert_eq!(out, all_delivered(20));
        assert_eq!(fake.log(0), values);
        assert!(fake.requests_to(0).iter().all(|r| r.len() <= 10));
    }

    #[tokio::test]
    async fn a_record_the_broker_will_not_take_alone_is_permanent_with_the_reason() {
        let fake = Fake::with(&[("orders", 1)]);
        *fake.max_bytes.lock() = Some(150);
        let out = state(1_000_000)
            .send(
                &fake,
                &fixed_topic("orders"),
                vec![
                    message("small"),
                    message(&"y".repeat(400)),
                    message("after"),
                ],
            )
            .await
            .unwrap();
        assert_eq!(
            out,
            vec![
                SendOutcome::Delivered,
                permanent(PERMANENT_RECORD_LIST_TOO_LARGE),
                SendOutcome::Delivered
            ]
        );
    }

    // ---- topics and the cache of them ----------------------------------------

    #[tokio::test]
    async fn the_topic_of_an_expression_is_checked_before_the_broker_is_asked() {
        let fake = Fake::with(&[("orders", 1)]);
        let out = state(1_000_000)
            .send(
                &fake,
                &expression_route(),
                vec![
                    to("orders", "ok"),
                    to("bad topic", "space"),
                    to("__consumer_offsets", "reserved"),
                    to("..", "dots"),
                    to(&"t".repeat(250), "long"),
                    to("", "empty"),
                ],
            )
            .await
            .unwrap();
        let mut expected = vec![permanent(PERMANENT_INVALID_TOPIC_NAME); 6];
        expected[0] = SendOutcome::Delivered;
        assert_eq!(out, expected);
        assert_eq!(fake.log(0), ["ok"]);
        assert_eq!(fake.asked.lock().clone(), vec![vec!["orders".to_string()]]);
    }

    #[tokio::test(start_paused = true)]
    async fn a_missing_topic_of_an_expression_is_one_dead_letter_remembered_for_30_seconds() {
        let fake = Fake::with(&[("orders", 1)]);
        let out = state(1_000_000);
        let route = expression_route();
        let send = |value: &'static str| {
            out.send(
                &fake,
                &route,
                vec![to("ghost", value), to("orders", "fine")],
            )
        };
        let first = send("a").await.unwrap();
        assert_eq!(
            first,
            vec![permanent(PERMANENT_TOPIC_NOT_FOUND), SendOutcome::Delivered]
        );
        assert_eq!(fake.metadata_requests(), 1);

        // Within the time the broker is not asked again.
        tokio::time::advance(NEGATIVE_TTL - Duration::from_secs(1)).await;
        let second = send("b").await.unwrap();
        assert_eq!(second[0], first[0]);
        assert_eq!(fake.metadata_requests(), 1);

        // After it the broker is asked, and a topic made in the meantime works.
        fake.topics.lock().insert("ghost".to_string(), 1);
        tokio::time::advance(Duration::from_secs(2)).await;
        let third = send("c").await.unwrap();
        assert_eq!(third, all_delivered(2));
        assert_eq!(fake.metadata_requests(), 2);
        assert_eq!(fake.asked.lock()[1], ["ghost"]);
    }

    #[tokio::test]
    async fn a_topic_without_rights_is_a_dead_letter_for_an_expression_and_a_fault_for_the_route() {
        let fake = Fake::with(&[("secret", 1)]);
        fake.denied.lock().push("secret".to_string());
        let out = state(1_000_000);
        let by_expression = out
            .send(&fake, &expression_route(), vec![to("secret", "a")])
            .await
            .unwrap();
        assert_eq!(
            by_expression,
            vec![permanent(PERMANENT_TOPIC_NOT_AUTHORIZED)]
        );
        let error = out
            .send(&fake, &fixed_topic("secret"), vec![message("b")])
            .await
            .unwrap_err();
        assert_eq!(
            (error.class, error.scope, error.code.as_str()),
            (
                ErrorClass::Config,
                ErrorScope::Route,
                "topic_not_authorized"
            )
        );
    }

    #[tokio::test]
    async fn a_missing_topic_of_the_route_is_a_fault_that_is_looked_at_again_every_time() {
        let fake = Fake::with(&[]);
        let out = state(1_000_000);
        for _ in 0..2 {
            let error = out
                .send(&fake, &fixed_topic("orders"), vec![message("a")])
                .await
                .unwrap_err();
            assert_eq!(
                (error.scope, error.code.as_str()),
                (ErrorScope::Route, "topic_not_found")
            );
        }
        assert_eq!(fake.metadata_requests(), 2);
        // Made since: the route works at once, with no wait for a timer.
        fake.topics.lock().insert("orders".to_string(), 1);
        let delivered = out
            .send(&fake, &fixed_topic("orders"), vec![message("a")])
            .await
            .unwrap();
        assert_eq!(delivered, all_delivered(1));
    }

    #[tokio::test(start_paused = true)]
    async fn the_partition_count_is_refreshed_after_the_interval_and_after_a_leader_error() {
        let fake = Fake::with(&[("orders", 2)]);
        let out = state(1_000_000);
        let route = fixed_topic("orders");
        out.send(&fake, &route, vec![message("a")]).await.unwrap();
        out.send(&fake, &route, vec![message("b")]).await.unwrap();
        assert_eq!(fake.metadata_requests(), 1);

        tokio::time::advance(Duration::from_secs(61)).await;
        fake.topics.lock().insert("orders".to_string(), 4);
        // A key of the fourth partition: one the old count could not reach.
        let key = (0..)
            .map(|n| format!("k{n}"))
            .find(|k| partition_for_key(k.as_bytes(), 4) == Some(3))
            .unwrap();
        out.send(&fake, &route, vec![keyed(&key, "c")])
            .await
            .unwrap();
        assert_eq!(fake.metadata_requests(), 2);
        assert_eq!(fake.log(3), ["c"]);

        // A leader error: the next send asks again.
        fake.script(0, vec![Some(Failure::NotLeaderOrFollower)]);
        let retried = out.send(&fake, &route, vec![message("d")]).await.unwrap();
        assert_eq!(retried, vec![retry("not_leader")]);
        out.send(&fake, &route, vec![message("d")]).await.unwrap();
        assert_eq!(fake.metadata_requests(), 3);
    }

    // ---- outcomes -----------------------------------------------------------

    async fn outcome_of(failure: Failure, route: &DriverRoute) -> Result<SendOutcome, DriverError> {
        let fake = Fake::with(&[("orders", 1)]);
        fake.script(0, vec![Some(failure)]);
        let out = state(1_000_000)
            .send(&fake, route, vec![message("a")])
            .await?;
        assert_eq!(out.len(), 1);
        Ok(out.into_iter().next().unwrap())
    }

    #[tokio::test]
    async fn answers_about_the_leader_the_replicas_and_the_quota_are_retried_in_order() {
        let route = fixed_topic("orders");
        for (failure, code) in [
            (Failure::NotLeaderOrFollower, "not_leader"),
            (Failure::LeaderNotAvailable, "leader_not_available"),
            (Failure::RequestTimedOut, "request_timed_out"),
            (Failure::NotEnoughReplicas, "not_enough_replicas"),
            (Failure::KafkaStorageError, "storage_error"),
            (Failure::Other, "broker_error"),
            (
                Failure::Retried(vec![Failure::NotLeaderOrFollower]),
                "not_leader",
            ),
        ] {
            assert_eq!(
                outcome_of(failure.clone(), &route).await.unwrap(),
                retry(code),
                "{failure:?}"
            );
        }
    }

    #[tokio::test]
    async fn a_lost_connection_is_a_connection_fault_when_nothing_was_answered() {
        let route = fixed_topic("orders");
        for (failure, code) in [
            (Failure::Net(NetFault::Timeout), "timeout"),
            (Failure::Net(NetFault::Network), "network"),
            (Failure::Closed, "closed"),
        ] {
            let error = outcome_of(failure.clone(), &route).await.unwrap_err();
            assert_eq!(
                (error.class, error.scope, error.code.as_str()),
                (ErrorClass::Transient, ErrorScope::Connection, code),
                "{failure:?}"
            );
        }
        let error = outcome_of(Failure::UnsupportedVersion, &route)
            .await
            .unwrap_err();
        assert_eq!(
            (error.class, error.code.as_str()),
            (ErrorClass::Config, "protocol")
        );
    }

    #[tokio::test]
    async fn a_connection_fault_of_one_group_is_transient_for_its_messages_only() {
        let fake = Fake::with(&[("orders", 2)]);
        fake.script(1, vec![Some(Failure::Net(NetFault::Timeout))]);
        let out = state(1_000_000)
            .send(&fake, &fixed_topic("orders"), vec![on(0, "a"), on(1, "b")])
            .await
            .unwrap();
        assert_eq!(
            out,
            vec![
                SendOutcome::Delivered,
                SendOutcome::Transient("timeout".to_string())
            ]
        );
    }

    #[tokio::test]
    async fn a_broker_that_cannot_answer_the_metadata_fails_the_call() {
        let fake = Fake::with(&[("orders", 1)]);
        *fake.metadata_failure.lock() = Some(Failure::Net(NetFault::Network));
        let error = state(1_000_000)
            .send(&fake, &fixed_topic("orders"), vec![message("a")])
            .await
            .unwrap_err();
        assert_eq!(
            (error.class, error.scope, error.code.as_str()),
            (ErrorClass::Transient, ErrorScope::Connection, "network")
        );
        assert_eq!(fake.requests(), 0);
    }

    #[tokio::test]
    async fn a_topic_that_goes_away_under_a_route_is_a_dead_letter_only_for_an_expression() {
        let route = fixed_topic("orders");
        let error = outcome_of(Failure::UnknownTopicOrPartition, &route)
            .await
            .unwrap_err();
        assert_eq!(
            (error.scope, error.code.as_str()),
            (ErrorScope::Route, "topic_not_found")
        );
        let error = outcome_of(Failure::TopicRefused, &route).await.unwrap_err();
        assert_eq!(
            (error.scope, error.code.as_str()),
            (ErrorScope::Route, "route_invalid")
        );

        let fake = Fake::with(&[("orders", 1)]);
        fake.script(0, vec![Some(Failure::UnknownTopicOrPartition)]);
        let out = state(1_000_000)
            .send(
                &fake,
                &expression_route(),
                vec![to("orders", "a"), to("orders", "b")],
            )
            .await
            .unwrap();
        assert_eq!(out, vec![permanent(PERMANENT_TOPIC_NOT_FOUND); 2]);
    }

    // ---- the record -----------------------------------------------------------

    #[tokio::test]
    async fn the_record_carries_key_value_headers_content_type_and_correlation_id() {
        let fake = Fake::with(&[("orders", 1)]);
        let message = OutMessage {
            key: Some(Bytes::from_static(b"k1")),
            headers: vec![
                ("tf-msg-id".to_string(), Bytes::from_static(b"inst/t/0/5")),
                ("x-bin".to_string(), Bytes::from_static(&[0, 255, 1, 0x80])),
                ("dup".to_string(), Bytes::from_static(b"first")),
                ("dup".to_string(), Bytes::from_static(b"last")),
            ],
            content_type: Some("application/json".to_string()),
            correlation_id: Some("corr-1".to_string()),
            ..self::message("payload")
        };
        let before = rskafka::chrono::Utc::now();
        state(1_000_000)
            .send(&fake, &fixed_topic("orders"), vec![message])
            .await
            .unwrap();
        let accepted = fake.accepted.lock();
        let record = &accepted[0].records[0];
        assert_eq!(record.key.as_deref(), Some(&b"k1"[..]));
        assert_eq!(record.value.as_deref(), Some(&b"payload"[..]));
        let expected: BTreeMap<String, Vec<u8>> = [
            ("tf-msg-id", b"inst/t/0/5".to_vec()),
            ("x-bin", vec![0, 255, 1, 0x80]),
            ("dup", b"last".to_vec()),
            ("content-type", b"application/json".to_vec()),
            ("correlation-id", b"corr-1".to_vec()),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_string(), v))
        .collect();
        assert_eq!(record.headers, expected);
        assert!(record.timestamp >= before);
    }

    // ---- review of K3 ------------------------------------------------------------

    #[tokio::test]
    async fn a_fixed_partition_the_topic_of_an_expression_lacks_is_one_dead_letter() {
        let fake = Fake::with(&[("small", 2), ("big", 8)]);
        let route = route(json!({"topic": "", "partitioner": "fixed", "partition": 5}));
        let out = state(1_000_000)
            .send(
                &fake,
                &route,
                vec![to("small", "a"), to("big", "b"), to("small", "c")],
            )
            .await
            .unwrap();
        assert_eq!(
            out,
            vec![
                permanent(PERMANENT_PARTITION_NOT_FOUND),
                SendOutcome::Delivered,
                permanent(PERMANENT_PARTITION_NOT_FOUND)
            ]
        );
        assert_eq!(fake.log(5), ["b"]);
    }

    #[tokio::test]
    async fn a_record_the_broker_calls_invalid_is_found_by_halving_and_dead_lettered() {
        let fake = Fake::with(&[("orders", 1)]);
        *fake.poison_failure.lock() = Some(Failure::InvalidRecord);
        let values = numbered(0..8);
        fake.poison(&[&values[3]]);
        let out = state(1_000_000)
            .send(&fake, &fixed_topic("orders"), batch(&values))
            .await
            .unwrap();
        for (n, outcome) in out.iter().enumerate() {
            let expected = if n == 3 {
                permanent(PERMANENT_INVALID_RECORD)
            } else {
                SendOutcome::Delivered
            };
            assert_eq!(*outcome, expected, "message {n}");
        }
    }

    #[tokio::test]
    async fn a_refused_timestamp_is_the_clock_of_this_node_and_is_not_halved() {
        let fake = Fake::with(&[("orders", 1)]);
        fake.script(0, vec![Some(Failure::InvalidTimestamp)]);
        let error = state(1_000_000)
            .send(&fake, &fixed_topic("orders"), batch(&numbered(0..8)))
            .await
            .unwrap_err();
        assert_eq!(
            (error.class, error.scope, error.code.as_str()),
            (ErrorClass::Config, ErrorScope::Route, "clock_skew")
        );
        assert_eq!(
            error.message,
            "the broker refuses the time of this node (clock skew)"
        );
        assert_eq!(fake.requests(), 1, "one request, no bisection");
    }

    #[tokio::test]
    async fn a_fault_of_the_route_in_part_of_a_batch_is_retried_without_blaming_the_connection() {
        // The broker no longer takes the version of a request, for one group.
        let fake = Fake::with(&[("orders", 2)]);
        fake.script(1, vec![Some(Failure::UnsupportedVersion)]);
        let out = state(1_000_000)
            .send(&fake, &fixed_topic("orders"), vec![on(0, "a"), on(1, "b")])
            .await
            .unwrap();
        assert_eq!(out, vec![SendOutcome::Delivered, retry("protocol")]);
    }

    #[tokio::test]
    async fn the_round_turn_is_kept_per_route_and_a_changed_route_is_read_again() {
        let fake = Fake::with(&[("orders", 3), ("other", 3)]);
        let out = state(1_000_000);
        let round = |id: &str, topic: &str| DriverRoute {
            route_id: id.to_string(),
            external: json!({"topic": topic, "partitioner": "round"}),
        };
        out.send(&fake, &round("a", "orders"), vec![message("a0")])
            .await
            .unwrap();
        out.send(&fake, &round("a", "orders"), vec![message("a1")])
            .await
            .unwrap();
        // Another route starts at its own first turn.
        out.send(&fake, &round("b", "orders"), vec![message("b0")])
            .await
            .unwrap();
        assert_eq!(fake.log(0), ["a0", "b0"]);
        assert_eq!(fake.log(1), ["a1"]);
        // The same route, edited to another topic, goes to the new one.
        out.send(&fake, &round("a", "other"), vec![message("a2")])
            .await
            .unwrap();
        let accepted = fake.accepted.lock();
        assert_eq!(accepted.last().unwrap().topic, "other");
    }

    #[tokio::test]
    async fn a_route_with_no_topic_and_no_destination_is_a_fault_of_the_route() {
        let fake = Fake::with(&[("orders", 1)]);
        let error = state(1_000_000)
            .send(&fake, &expression_route(), vec![message("a")])
            .await
            .unwrap_err();
        assert_eq!(
            (error.class, error.scope, error.code.as_str()),
            (ErrorClass::Config, ErrorScope::Route, "topic_required")
        );
        assert_eq!(fake.metadata_requests(), 0);
    }

    #[tokio::test]
    async fn the_topic_of_the_route_wins_over_the_same_name_from_an_expression() {
        let fake = Fake::with(&[("orders", 1)]);
        // The first message is the expression's, the second the route's: the
        // broker losing the topic is the route's fault, not a dead letter.
        fake.script(0, vec![Some(Failure::UnknownTopicOrPartition)]);
        let error = state(1_000_000)
            .send(
                &fake,
                &fixed_topic("orders"),
                vec![to("orders", "x"), message("y")],
            )
            .await
            .unwrap_err();
        assert_eq!(
            (error.scope, error.code.as_str()),
            (ErrorScope::Route, "topic_not_found")
        );
    }

    #[tokio::test(start_paused = true)]
    async fn the_topics_remembered_are_the_recent_ones() {
        let fake = Fake::with(&[("a", 1), ("b", 1)]);
        let out = state(1_000_000);
        out.send(&fake, &expression_route(), vec![to("a", "1")])
            .await
            .unwrap();
        assert_eq!(out.cached_topics(), 1);
        // Older than the refresh interval and the negative time: gone when
        // the next topic is learned.
        tokio::time::advance(Duration::from_secs(61)).await;
        out.send(&fake, &expression_route(), vec![to("b", "2")])
            .await
            .unwrap();
        assert_eq!(out.cached_topics(), 1);
    }

    #[tokio::test]
    async fn the_topics_remembered_are_at_most_4096_whatever_an_expression_makes() {
        let fake = Fake::with(&[]);
        let out = state(1_000_000);
        let messages: Vec<_> = (0..4200).map(|n| to(&format!("t{n}"), "v")).collect();
        let result = out
            .send(&fake, &expression_route(), messages)
            .await
            .unwrap();
        assert_eq!(result, vec![permanent(PERMANENT_TOPIC_NOT_FOUND); 4200]);
        assert_eq!(out.cached_topics(), 4096);
    }
}

// =============================================================================
// Against a real broker (ignored by default)
// =============================================================================
// Run under `scripts/bridges/with-kafka.sh`, which exports the listeners and
// users, after creating the topic named by TENTAFLOW_KAFKA_LIVE_TOPIC (a
// topic with three partitions that the user `tf` may read and write, and the
// user `ro` may only read). `TENTAFLOW_BRIDGE_TEST_KAFKA_PROXY_URL` is the
// listener whose advertised address is wrong (see the report of wave K2).
// =============================================================================

mod live {
    use std::collections::BTreeMap;
    use std::sync::Arc;

    use serde_json::json;
    use tentaflow_protocol::environment::NodeEnvironment;

    use super::super::kafka::KafkaDriverFactory;
    use super::super::model::{BridgeSecret, RouteDirection};
    use super::super::test_connection::{self, TestStep};
    use super::config;
    use super::connection::uuid_route;

    fn var(name: &str) -> String {
        std::env::var(format!("TENTAFLOW_BRIDGE_TEST_KAFKA_{name}")).unwrap_or_else(|_| {
            panic!("run under scripts/bridges/with-kafka.sh: {name} is not set")
        })
    }

    async fn run(
        host: &str,
        auth: serde_json::Value,
        password: Option<String>,
        routes: Vec<super::super::model::BridgeRoute>,
    ) -> Vec<TestStep> {
        let mut cfg = config(
            json!({"hosts": [host], "connect_timeout_ms": 5000, "request_timeout_ms": 5000}),
            routes,
        );
        cfg.auth = auth.as_object().cloned().unwrap_or_default();
        let secrets: BTreeMap<String, BridgeSecret> = password
            .map(|p| ("password".to_string(), BridgeSecret::new(p)))
            .into_iter()
            .collect();
        test_connection::run(
            Arc::new(KafkaDriverFactory::new()),
            NodeEnvironment::Dev,
            "bridge-live",
            &cfg,
            secrets,
        )
        .await
    }

    fn step<'a>(steps: &'a [TestStep], name: &str) -> &'a TestStep {
        steps.iter().find(|s| s.step == name).unwrap()
    }

    #[tokio::test]
    #[ignore = "needs a broker: scripts/bridges/with-kafka.sh"]
    async fn a_plain_listener_connects_and_its_places_are_checked() {
        let topic = std::env::var("TENTAFLOW_KAFKA_LIVE_TOPIC").unwrap();
        // The same topic both ways is a loop unless the echo is allowed.
        let mut out = uuid_route(RouteDirection::Out, json!({"topic": topic}));
        out.loop_guard = json!({"allow_echo": true});
        let routes = vec![
            out,
            uuid_route(RouteDirection::In, json!({"topics": [topic]})),
        ];
        let steps = run(&var("URL"), json!({}), None, routes).await;
        eprintln!("{steps:#?}");
        assert!(steps.iter().all(|s| s.ok), "{steps:?}");
        assert_eq!(step(&steps, "connect").detail, "brokers=1");
        assert_eq!(step(&steps, "places").detail, "places=2");

        let missing = vec![uuid_route(
            RouteDirection::Out,
            json!({"topic": "tf-no-such-topic"}),
        )];
        let steps = run(&var("URL"), json!({}), None, missing).await;
        eprintln!("{steps:#?}");
        assert!(step(&steps, "connect").ok);
        assert_eq!(step(&steps, "places").message_code, "place_missing");

        let fixed = vec![uuid_route(
            RouteDirection::Out,
            json!({"topic": topic, "partitioner": "fixed", "partition": 7}),
        )];
        let steps = run(&var("URL"), json!({}), None, fixed).await;
        assert_eq!(step(&steps, "places").message_code, "place_missing");

        let many = vec![uuid_route(
            RouteDirection::In,
            json!({"topics": [topic], "max_partitions": 1}),
        )];
        let steps = run(&var("URL"), json!({}), None, many).await;
        assert_eq!(step(&steps, "places").message_code, "config_invalid");
    }

    #[tokio::test]
    #[ignore = "needs a broker: scripts/bridges/with-kafka.sh"]
    async fn the_sasl_listener_logs_in_and_refuses_a_wrong_password() {
        let topic = std::env::var("TENTAFLOW_KAFKA_LIVE_TOPIC").unwrap();
        for mechanism in ["plain", "scram_sha_256", "scram_sha_512"] {
            let auth = json!({"mechanism": mechanism, "username": var("USER")});
            let routes = vec![uuid_route(RouteDirection::Out, json!({"topic": topic}))];
            let steps = run(&var("SASL_URL"), auth.clone(), Some(var("PASS")), routes).await;
            eprintln!("{mechanism}: {steps:#?}");
            assert!(steps.iter().all(|s| s.ok), "{mechanism}: {steps:?}");

            let steps = run(
                &var("SASL_URL"),
                auth,
                Some("wrong".to_string()),
                Vec::new(),
            )
            .await;
            let connect = step(&steps, "connect");
            assert_eq!(
                connect.message_code, "auth_refused",
                "{mechanism}: {connect:?}"
            );
        }
    }

    #[tokio::test]
    #[ignore = "needs a broker: scripts/bridges/with-kafka.sh"]
    async fn the_read_only_user_may_read_but_not_write() {
        let topic = std::env::var("TENTAFLOW_KAFKA_LIVE_TOPIC").unwrap();
        let auth = json!({"mechanism": "scram_sha_256", "username": var("RO_USER")});
        let out = vec![uuid_route(RouteDirection::Out, json!({"topic": topic}))];
        let steps = run(&var("SASL_URL"), auth.clone(), Some(var("RO_PASS")), out).await;
        eprintln!("{steps:#?}");
        assert_eq!(step(&steps, "places").message_code, "place_refused");
        let read = vec![uuid_route(RouteDirection::In, json!({"topics": [topic]}))];
        let steps = run(&var("SASL_URL"), auth, Some(var("RO_PASS")), read).await;
        assert!(steps.iter().all(|s| s.ok), "{steps:?}");
    }

    #[tokio::test]
    #[ignore = "needs a broker: scripts/bridges/with-kafka.sh"]
    async fn a_listener_that_advertises_a_dead_address_is_found_by_the_connect_step() {
        let proxy = var("PROXY_URL");
        assert!(
            !proxy.is_empty(),
            "start the broker with a dead advertised address"
        );
        let auth = json!({"mechanism": "plain", "username": var("USER")});
        let steps = run(&proxy, auth, Some(var("PASS")), Vec::new()).await;
        eprintln!("{steps:#?}");
        let connect = step(&steps, "connect");
        assert!(!connect.ok);
        assert_eq!(connect.message_code, "connect_failed");
        assert!(
            connect.detail.starts_with("broker=127.0.0.1:"),
            "{}",
            connect.detail
        );
    }

    #[tokio::test]
    #[ignore = "needs a broker: scripts/bridges/with-kafka.sh"]
    async fn a_refused_bootstrap_address_fails_the_connect_step() {
        let steps = run("127.0.0.1:1", json!({}), None, Vec::new()).await;
        let connect = step(&steps, "connect");
        assert_eq!(
            (connect.message_code, connect.detail.as_str()),
            ("connect_failed", "")
        );
    }
}
