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
    classify, PERMANENT_CORRUPT_MESSAGE, PERMANENT_INVALID_TIMESTAMP, PERMANENT_MESSAGE_TOO_LARGE,
    PERMANENT_RECORD_LIST_TOO_LARGE, PERMANENT_TOPIC_NOT_AUTHORIZED, PERMANENT_TOPIC_NOT_FOUND,
    PERMANENT_TOPIC_REFUSED, SOURCE_GAP_CODE,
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
        PERMANENT_INVALID_TIMESTAMP,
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
        Failure::InvalidTimestamp,
    ] {
        assert!(failure.is_batch_permanent());
        assert!(matches!(
            classify(&failure, TopicSource::Fixed),
            Verdict::Permanent(_)
        ));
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
