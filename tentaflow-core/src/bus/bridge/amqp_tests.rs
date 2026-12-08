// =============================================================================
// File: bus/bridge/amqp_tests.rs - tests of the AMQP driver
// =============================================================================
// The unit tests here need nothing. What needs a RabbitMQ (connect, publish,
// consume) is in `tests/bus_bridge_amqp.rs`, which runs against the broker of
// `tests/bridges/docker-compose.yml` or any broker named by the
// `TENTAFLOW_BRIDGE_TEST_AMQP_*` variables.
// =============================================================================

use std::time::Duration;

use serde_json::{json, Map, Value};

use super::amqp::*;
use bytes::Bytes;

use super::driver::{ErrorClass, ErrorScope, OutMessage, SendOutcome};
use super::model::{BridgeConfig, BridgeKind, BridgeRoute, RouteDirection};

fn map(value: Value) -> Map<String, Value> {
    value.as_object().cloned().unwrap_or_default()
}

fn route(direction: RouteDirection, external: Value) -> BridgeRoute {
    BridgeRoute {
        route_id: format!("r-{}", external),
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
        name: "rabbit".into(),
        kind: BridgeKind::Amqp,
        environment: "dev".into(),
        endpoint: map(endpoint),
        tls: Map::new(),
        auth: map(json!({"username": "tf"})),
        limits: None,
        routes,
    }
}

fn hosts() -> Value {
    json!({"hosts": ["broker.example.com:5672"]})
}

// ---------------------------------------------------------------------------
// Settings and validation
// ---------------------------------------------------------------------------

#[test]
fn a_minimal_config_is_accepted_and_defaults_apply() {
    let cfg = config(
        hosts(),
        vec![
            route(RouteDirection::Out, json!({"routing_key": "q1"})),
            route(RouteDirection::In, json!({"queue": "q2"})),
        ],
    );
    validate_config(&cfg).unwrap();
    let settings = AmqpSettings::parse(&cfg.endpoint, &cfg.auth).unwrap();
    assert_eq!(settings.vhost, "/");
    assert_eq!(settings.heartbeat_s, 30);
    assert_eq!(settings.connect_timeout, Duration::from_secs(10));
    assert_eq!(settings.request_timeout, Duration::from_secs(30));
    assert_eq!(
        settings.auth,
        AuthMode::Plain {
            username: "tf".into()
        }
    );
    let out = OutSettings::parse(&json!({"routing_key": "q1"}), false).unwrap();
    assert_eq!(out.exchange, "");
    assert!(out.mandatory, "mandatory is on unless switched off");
    let input = InSettings::parse(&json!({"queue": "q2"})).unwrap();
    assert_eq!(input.prefetch, 500);
    assert!(!input.create_queue);
    assert_eq!(input.queue_type, QueueType::Quorum);
}

#[test]
fn unknown_and_out_of_range_endpoint_settings_are_refused_with_their_path() {
    for (endpoint, field) in [
        (json!({"hosts": ["h:5672"], "turbo": 1}), "endpoint.turbo"),
        // MQTT's keys do not belong to AMQP.
        (
            json!({"hosts": ["h:5672"], "version": "v5"}),
            "endpoint.version",
        ),
        (
            json!({"hosts": ["h:5672"], "heartbeat_s": 0}),
            "endpoint.heartbeat_s",
        ),
        (
            json!({"hosts": ["h:5672"], "heartbeat_s": 1201}),
            "endpoint.heartbeat_s",
        ),
        (
            json!({"hosts": ["h:5672"], "connect_timeout_ms": 999}),
            "endpoint.connect_timeout_ms",
        ),
        (
            json!({"hosts": ["h:5672"], "request_timeout_ms": 300_001}),
            "endpoint.request_timeout_ms",
        ),
        (json!({"hosts": ["h:5672"], "vhost": ""}), "endpoint.vhost"),
        (
            json!({"hosts": ["h:5672"], "vhost": "a\nb"}),
            "endpoint.vhost",
        ),
        (json!({"hosts": ["h:5672"], "vhost": 7}), "endpoint.vhost"),
    ] {
        assert_eq!(
            validate_config(&config(endpoint, vec![]))
                .unwrap_err()
                .field,
            field
        );
    }
    let long = "v".repeat(256);
    let cfg = config(json!({"hosts": ["h:5672"], "vhost": long}), vec![]);
    assert_eq!(validate_config(&cfg).unwrap_err().field, "endpoint.vhost");
    let cfg = config(json!({"hosts": ["h:5672"], "vhost": "/tf"}), vec![]);
    validate_config(&cfg).unwrap();
}

#[test]
fn a_host_with_a_scheme_a_login_or_a_path_is_refused_without_quoting_it() {
    for host in [
        "amqp://h:5672",
        "user:s3cret@h:5672",
        "user@h:5672",
        "h:5672/vhost",
    ] {
        let cfg = config(json!({ "hosts": [host] }), vec![]);
        let error = validate_config(&cfg).unwrap_err();
        assert_eq!(error.field, "endpoint.hosts", "{host}");
        assert!(!format!("{error:?}").contains("s3cret"), "{host}");
    }
}

#[test]
fn login_is_plain_by_default_and_external_needs_mutual_tls_and_no_user() {
    let mut cfg = config(hosts(), vec![]);
    cfg.auth = map(json!({"mechanism": "plain"}));
    assert_eq!(validate_config(&cfg).unwrap_err().field, "auth.username");
    cfg.auth = map(json!({"mechanism": "none"}));
    assert_eq!(validate_config(&cfg).unwrap_err().field, "auth.mechanism");
    cfg.auth = map(json!({"mechanism": "external"}));
    assert_eq!(validate_config(&cfg).unwrap_err().field, "auth.mechanism");
    cfg.tls = map(json!({"mode": "mutual"}));
    validate_config(&cfg).unwrap();
    cfg.auth = map(json!({"mechanism": "external", "username": "tf"}));
    assert_eq!(validate_config(&cfg).unwrap_err().field, "auth.username");
    cfg.auth = map(json!({"username": "tf", "extra": true}));
    assert_eq!(validate_config(&cfg).unwrap_err().field, "auth.extra");
}

#[test]
fn external_login_without_a_client_certificate_is_refused_when_the_configuration_is_checked() {
    // Server-only TLS (or none) cannot carry an EXTERNAL login: the check says
    // so, and what is missing, before any connection is tried.
    for tls in [json!({"mode": "server"}), json!({"mode": "off"}), json!({})] {
        let mut cfg = config(hosts(), vec![]);
        cfg.auth = map(json!({"mechanism": "external"}));
        cfg.tls = map(tls.clone());
        let error = validate_config(&cfg).unwrap_err();
        assert_eq!(error.field, "auth.mechanism", "{tls}");
        assert!(
            error.message.contains("TLS mode mutual"),
            "the refusal names what is missing: {}",
            error.message
        );
    }
}

#[test]
fn a_user_name_is_never_trimmed_silently() {
    let mut cfg = config(hosts(), vec![]);
    for name in [" tf", "tf ", "tf\n", "\ttf"] {
        cfg.auth = map(json!({"username": name}));
        let error = validate_config(&cfg).unwrap_err();
        assert_eq!(error.field, "auth.username", "{name:?}");
        assert!(error.message.contains("whitespace"), "{}", error.message);
    }
    cfg.auth = map(json!({"username": "t f"}));
    validate_config(&cfg).expect("a space inside the name is the broker's business");
    cfg.auth = map(json!({"username": "tf"}));
    let parsed = AmqpSettings::parse(&cfg.endpoint, &cfg.auth).unwrap();
    assert_eq!(
        parsed.auth,
        AuthMode::Plain {
            username: "tf".into()
        }
    );
}

#[test]
fn the_port_must_be_a_whole_number_from_1_to_65535() {
    for port in [
        json!(0),
        json!(65_536),
        json!(-1),
        json!("5672"),
        json!(5672.5),
    ] {
        let endpoint = json!({"hosts": ["h"], "port": port});
        let error = validate_config(&config(endpoint, vec![])).unwrap_err();
        assert_eq!(error.field, "endpoint.port", "{port}");
        assert!(error.message.contains("1 to 65535"), "{}", error.message);
    }
    for port in [json!(1), json!(5672), json!(65_535)] {
        let endpoint = json!({"hosts": ["h"], "port": port});
        validate_config(&config(endpoint, vec![])).unwrap();
    }
}

#[test]
fn out_route_rules() {
    let ok = |external: Value| OutSettings::parse(&external, false);
    // The default exchange needs a key (the queue name) unless the mapping has
    // a destination expression.
    let error = ok(json!({})).unwrap_err();
    assert_eq!(
        (error.field.as_str(), error.code),
        ("external.routing_key", "routing_key_empty")
    );
    assert!(OutSettings::parse(&json!({}), true).is_ok());
    // A named exchange may take an empty key (fanout).
    let fanout = ok(json!({"exchange": "amq.fanout"})).unwrap();
    assert_eq!(
        (fanout.exchange.as_str(), fanout.routing_key.as_str()),
        ("amq.fanout", "")
    );
    assert!(
        !ok(json!({"routing_key": "k", "mandatory": false}))
            .unwrap()
            .mandatory
    );
    for (external, field) in [
        (
            json!({"routing_key": "k", "mandatory": "yes"}),
            "external.mandatory",
        ),
        (
            json!({"routing_key": "k", "exchange": 5}),
            "external.exchange",
        ),
        (
            json!({"routing_key": "k", "exchange": "a\tb"}),
            "external.exchange",
        ),
        (
            json!({"routing_key": "k".repeat(256)}),
            "external.routing_key",
        ),
        (json!({"routing_key": "k", "queue": "q"}), "external.queue"),
        (json!({"routing_key": "k", "topic": "t"}), "external.topic"),
    ] {
        assert_eq!(ok(external).unwrap_err().field, field);
    }
    // The route index is part of the path a save is refused with.
    let cfg = config(hosts(), vec![route(RouteDirection::Out, json!({}))]);
    assert_eq!(
        validate_config(&cfg).unwrap_err().field,
        "routes[0].external.routing_key"
    );
    let mut with_destination = route(RouteDirection::Out, json!({}));
    with_destination.mapping = json!({"destination": "payload.kind"});
    validate_config(&config(hosts(), vec![with_destination])).unwrap();
}

#[test]
fn in_route_rules() {
    let parse = |external: Value| InSettings::parse(&external);
    let full = parse(
        json!({"queue": "q", "prefetch": 2000, "create_queue": true, "queue_type": "classic"}),
    )
    .unwrap();
    assert_eq!(
        (full.prefetch, full.create_queue, full.queue_type),
        (2000, true, QueueType::Classic)
    );
    for (external, field, code) in [
        (json!({}), "external.queue", "invalid"),
        (json!({"queue": ""}), "external.queue", "invalid"),
        (
            json!({"queue": "q".repeat(256)}),
            "external.queue",
            "invalid",
        ),
        (
            json!({"queue": "q", "prefetch": 0}),
            "external.prefetch",
            "invalid",
        ),
        (
            json!({"queue": "q", "prefetch": 2001}),
            "external.prefetch",
            "invalid",
        ),
        (
            json!({"queue": "q", "create_queue": 1}),
            "external.create_queue",
            "invalid",
        ),
        // `queue_type` is only for a queue the bridge creates.
        (
            json!({"queue": "q", "queue_type": "quorum"}),
            "external.queue_type",
            "invalid",
        ),
        (
            json!({"queue": "q", "create_queue": true, "queue_type": "stream"}),
            "external.queue_type",
            "invalid",
        ),
        (
            json!({"queue": "amq.gen-x", "create_queue": true}),
            "external.queue",
            "queue_reserved",
        ),
        (
            json!({"queue": "q", "exchange": "e"}),
            "external.exchange",
            "invalid",
        ),
    ] {
        let error = parse(external.clone()).unwrap_err();
        assert_eq!(
            (error.field.as_str(), error.code),
            (field, code),
            "{external}"
        );
    }
    // Reading an existing amq.* queue is fine, only creating one is not.
    parse(json!({"queue": "amq.rabbitmq.reply-to"})).unwrap();
}

#[test]
fn two_in_routes_may_not_read_the_same_queue_even_when_one_is_switched_off() {
    let a = route(RouteDirection::In, json!({"queue": "q"}));
    let mut b = route(RouteDirection::In, json!({"queue": "q", "prefetch": 5}));
    b.route_id = "other".into();
    let error = validate_config(&config(hosts(), vec![a.clone(), b.clone()])).unwrap_err();
    assert_eq!(
        (error.field.as_str(), error.code),
        ("routes[1].external.queue", "queue_duplicate")
    );
    // A switched-off route counts too: switching it on later must not turn a
    // saved configuration into an invalid one.
    b.enabled = false;
    let error = validate_config(&config(hosts(), vec![a, b])).unwrap_err();
    assert_eq!(error.code, "queue_duplicate");
}

// ---------------------------------------------------------------------------
// FaultKind
// ---------------------------------------------------------------------------

fn amqp_error(kind: lapin::protocol::AMQPErrorKind, text: &str) -> lapin::Error {
    lapin::ErrorKind::ProtocolError(lapin::protocol::AMQPError::new(kind, text.into())).into()
}

fn soft(error: lapin::protocol::AMQPSoftError, text: &str) -> lapin::Error {
    amqp_error(lapin::protocol::AMQPErrorKind::Soft(error), text)
}

fn hard(error: lapin::protocol::AMQPHardError) -> lapin::Error {
    amqp_error(lapin::protocol::AMQPErrorKind::Hard(error), "x")
}

fn io(kind: std::io::ErrorKind) -> lapin::Error {
    std::io::Error::from(kind).into()
}

#[test]
fn reply_codes_are_classified_by_what_the_connection_was_doing() {
    use lapin::protocol::AMQPHardError as H;
    use lapin::protocol::AMQPSoftError as S;
    use FaultKind as F;
    use Phase::{Connect, Publish, Queue};
    let cases: Vec<(lapin::Error, Phase, FaultKind)> = vec![
        // 403: a refused login while connecting, a permission on a channel.
        (soft(S::ACCESSREFUSED, "x"), Connect, F::AuthRefused),
        (soft(S::ACCESSREFUSED, "x"), Publish, F::TopicNotAuthorized),
        (soft(S::ACCESSREFUSED, "x"), Queue, F::TopicNotAuthorized),
        // 530 while opening the connection: the vhost.
        (hard(H::NOTALLOWED), Connect, F::VhostNotAllowed),
        (hard(H::INVALIDPATH), Connect, F::VhostNotAllowed),
        (soft(S::NOTFOUND, "x"), Publish, F::ExchangeNotFound),
        (soft(S::NOTFOUND, "x"), Queue, F::QueueNotFound),
        (
            soft(S::PRECONDITIONFAILED, "inequivalent arg"),
            Queue,
            F::DeclareMismatch,
        ),
        (
            soft(
                S::PRECONDITIONFAILED,
                "message size 2097152 is larger than configured max size 1048576",
            ),
            Publish,
            F::MessageTooLarge,
        ),
        (soft(S::CONTENTTOOLARGE, "x"), Publish, F::MessageTooLarge),
        (
            soft(S::PRECONDITIONFAILED, "something else"),
            Publish,
            F::RouteInvalid,
        ),
        (soft(S::RESOURCELOCKED, "x"), Queue, F::QueueLocked),
        (hard(H::CONNECTIONFORCED), Publish, F::ServerUnavailable),
        (hard(H::INTERNALERROR), Queue, F::ServerUnavailable),
        (hard(H::FRAMEERROR), Publish, F::Protocol),
        // Network.
        (
            io(std::io::ErrorKind::ConnectionRefused),
            Connect,
            F::Network,
        ),
        (io(std::io::ErrorKind::ConnectionReset), Publish, F::Closed),
        (io(std::io::ErrorKind::UnexpectedEof), Queue, F::Closed),
        (io(std::io::ErrorKind::TimedOut), Connect, F::Timeout),
        (
            lapin::ErrorKind::MissingHeartbeatError.into(),
            Publish,
            F::Timeout,
        ),
        (
            lapin::ErrorKind::InvalidConnectionState(lapin::ConnectionState::Closed).into(),
            Publish,
            F::Closed,
        ),
        (
            lapin::ErrorKind::ChannelsLimitReached.into(),
            Queue,
            F::ServerUnavailable,
        ),
    ];
    for (error, phase, expected) in cases {
        assert_eq!(
            FaultKind::from_lapin(&error, phase),
            expected,
            "{error} in {phase:?}"
        );
    }
}

#[test]
fn a_tls_failure_inside_an_io_error_is_a_certificate_or_a_handshake_problem() {
    use rustls::AlertDescription as A;
    let tls = |error: rustls::Error| -> lapin::Error {
        std::io::Error::new(std::io::ErrorKind::InvalidData, error).into()
    };
    assert_eq!(
        FaultKind::from_lapin(
            &tls(rustls::Error::InvalidCertificate(
                rustls::CertificateError::UnknownIssuer
            )),
            Phase::Connect
        ),
        FaultKind::TlsCertificate
    );
    assert_eq!(
        FaultKind::from_lapin(
            &tls(rustls::Error::General("server key is not pinned".into())),
            Phase::Connect
        ),
        FaultKind::TlsCertificate
    );
    // TLS 1.3 reports a missing client certificate after the handshake.
    assert_eq!(
        FaultKind::from_lapin(
            &tls(rustls::Error::AlertReceived(A::CertificateRequired)),
            Phase::Connect
        ),
        FaultKind::TlsCertificate
    );
    assert_eq!(
        FaultKind::from_lapin(
            &tls(rustls::Error::AlertReceived(A::HandshakeFailure)),
            Phase::Connect
        ),
        FaultKind::TlsHandshake
    );
    assert_eq!(
        FaultKind::from_lapin(
            &tls(rustls::Error::AlertReceived(A::InternalError)),
            Phase::Connect
        ),
        FaultKind::Network
    );
}

#[test]
fn every_fault_has_the_class_scope_and_code_of_the_design() {
    use ErrorClass::{Auth, Config, Transient};
    use ErrorScope::{Connection, Route};
    use FaultKind as F;
    let table = [
        (F::AuthRefused, "auth_refused", Auth, Connection),
        (F::VhostNotAllowed, "vhost_not_allowed", Config, Connection),
        (F::Protocol, "protocol", Config, Connection),
        (F::TlsCertificate, "tls_certificate", Config, Connection),
        (F::TlsHandshake, "tls_handshake", Config, Connection),
        (F::Network, "network", Transient, Connection),
        (F::Closed, "closed", Transient, Connection),
        (
            F::ServerUnavailable,
            "server_unavailable",
            Transient,
            Connection,
        ),
        (F::Timeout, "timeout", Transient, Connection),
        (F::ExchangeNotFound, "exchange_not_found", Config, Route),
        (F::QueueNotFound, "queue_not_found", Config, Route),
        (F::TopicNotAuthorized, "topic_not_authorized", Config, Route),
        (F::DeclareMismatch, "declare_mismatch", Config, Route),
        (F::MessageTooLarge, "message_too_large", Config, Route),
        (F::RouteInvalid, "route_invalid", Config, Route),
        (F::QueueLocked, "queue_locked", Transient, Route),
        (F::BrokerBlocked, "broker_blocked", Transient, Route),
    ];
    for (fault, code, class, scope) in table {
        let error = fault.into_error();
        assert_eq!(
            (error.code.as_str(), error.class, error.scope),
            (code, class, scope),
            "{fault:?}"
        );
        assert_eq!(fault.code(), code);
        assert!(!fault.message().is_empty());
    }
}

#[test]
fn a_handshake_or_protocol_fault_after_a_working_connection_is_ridden_out() {
    // The first connect says "configuration"; a broker that restarts mid-run
    // must not turn a working bridge into a configuration error.
    for fault in [FaultKind::TlsHandshake, FaultKind::Protocol] {
        assert_eq!(fault.into_error().class, ErrorClass::Config);
        assert_eq!(
            fault.into_error_after_connect().class,
            ErrorClass::Transient
        );
        assert!(fault.is_fatal());
        assert!(!fault.is_fatal_after_connect());
    }
    // A refused login or a bad certificate stays fatal.
    for fault in [
        FaultKind::AuthRefused,
        FaultKind::VhostNotAllowed,
        FaultKind::TlsCertificate,
    ] {
        assert!(fault.is_fatal_after_connect());
        assert_eq!(fault.into_error_after_connect(), fault.into_error());
    }
    assert!(!FaultKind::Network.is_fatal());
}

#[test]
fn fault_texts_never_carry_what_the_broker_said() {
    // The broker's own words only decide the class; they are not copied.
    let error = soft(
        lapin::protocol::AMQPSoftError::ACCESSREFUSED,
        "login refused for user hunter2",
    );
    let fault = FaultKind::from_lapin(&error, Phase::Connect);
    assert!(!fault.into_error().message.contains("hunter2"));
}

// ---------------------------------------------------------------------------
// Out: return attribution and the outcome of a batch
// ---------------------------------------------------------------------------

fn ids(n: usize) -> Vec<String> {
    (0..n).map(|i| format!("inst/topic/0/{i}")).collect()
}

fn view(settled: Settled, returned: Option<&str>) -> ConfirmView {
    ConfirmView {
        settled,
        returned_id: returned.map(str::to_string),
        returned_anonymous: false,
    }
}

#[test]
fn a_return_is_attributed_by_message_id_not_by_the_confirm_that_carried_it() {
    let ids = ids(10);
    // lapin hands the oldest waiting return to whichever confirm completes
    // next: here message 3's return sits on confirm 0 and message 7's on
    // confirm 9, and only message 5's is on its own confirm.
    let mut views: Vec<ConfirmView> = (0..10).map(|_| view(Settled::Ack, None)).collect();
    views[0].returned_id = Some(ids[3].clone());
    views[5].returned_id = Some(ids[5].clone());
    views[9].returned_id = Some(ids[7].clone());
    let fates = attribute(&ids, &views);
    for (i, fate) in fates.iter().enumerate() {
        let expected = if [3, 5, 7].contains(&i) {
            Fate::Unroutable
        } else {
            Fate::Delivered
        };
        assert_eq!(*fate, expected, "message {i}");
    }
}

#[test]
fn every_seventh_message_of_a_thousand_is_unroutable_wherever_its_return_sits() {
    let ids = ids(1000);
    let returned: Vec<usize> = (0..1000).filter(|i| i % 7 == 0).collect();
    let mut views: Vec<ConfirmView> = (0..1000).map(|_| view(Settled::Ack, None)).collect();
    // Hash-map order of a multiple ack: the returns land on shuffled confirms
    // (one per confirm, as lapin attaches at most one).
    for (n, message) in returned.iter().enumerate() {
        let carrier = (n * 389 + 11) % 1000;
        assert!(
            views[carrier].returned_id.is_none(),
            "a carrier is used once"
        );
        views[carrier].returned_id = Some(ids[*message].clone());
    }
    let fates = attribute(&ids, &views);
    let unroutable: Vec<usize> = fates
        .iter()
        .enumerate()
        .filter(|(_, f)| **f == Fate::Unroutable)
        .map(|(i, _)| i)
        .collect();
    assert_eq!(unroutable, returned, "exactly the returned messages");
    assert!(fates
        .iter()
        .enumerate()
        .all(|(i, f)| i % 7 == 0 || *f == Fate::Delivered));
}

#[test]
fn a_nack_is_a_nack_a_lost_confirm_is_lost_and_a_return_beats_both() {
    let ids = ids(4);
    let views = vec![
        view(Settled::Nack, None),
        view(Settled::Lost, None),
        view(Settled::Nack, None),
        view(Settled::Ack, Some(&ids[2])),
    ];
    assert_eq!(
        attribute(&ids, &views),
        vec![Fate::Nack, Fate::Lost, Fate::Unroutable, Fate::Delivered]
    );
}

#[test]
fn a_return_that_cannot_be_tied_to_the_batch_fails_closed() {
    let ids = ids(4);
    // A return for a message that is not in the batch: it may have been any of
    // them, so none of the acknowledged ones is called delivered.
    let mut views = vec![view(Settled::Ack, None); 4];
    views[2].returned_id = Some("someone/else/9/9".to_string());
    assert_eq!(attribute(&ids, &views), vec![Fate::Unverified; 4]);

    // A return without a message id.
    let mut views = vec![view(Settled::Ack, None); 4];
    views[1].returned_anonymous = true;
    assert_eq!(attribute(&ids, &views), vec![Fate::Unverified; 4]);

    // `NotRequested` in a confirm-mode channel is no answer.
    let mut views = vec![view(Settled::Ack, None); 4];
    views[3].settled = Settled::NotRequested;
    assert_eq!(attribute(&ids, &views), vec![Fate::Unverified; 4]);

    // What is known stays known: a matched return is still unroutable, a nack
    // is still a nack, a lost confirm is still lost.
    let views = vec![
        view(Settled::Ack, Some(&ids[0])),
        view(Settled::Nack, None),
        view(Settled::Lost, None),
        ConfirmView {
            returned_anonymous: true,
            ..view(Settled::Ack, None)
        },
    ];
    assert_eq!(
        attribute(&ids, &views),
        vec![Fate::Unroutable, Fate::Nack, Fate::Lost, Fate::Unverified]
    );
    // Nothing odd: delivered.
    assert_eq!(
        attribute(&ids, &vec![view(Settled::Ack, None); 4]),
        vec![Fate::Delivered; 4]
    );
}

#[test]
fn an_unverified_message_is_sent_again_in_order_not_dead_lettered() {
    let outcomes = outcomes_of(
        &[Fate::Delivered, Fate::Unverified, Fate::Unroutable],
        BatchEnd::Complete,
    )
    .unwrap();
    assert_eq!(outcomes[0], SendOutcome::Delivered);
    assert_eq!(outcomes[1], SendOutcome::Retry(UNVERIFIED.to_string()));
    assert!(matches!(outcomes[2], SendOutcome::Permanent(_)));
}

#[test]
fn outcomes_of_a_complete_batch() {
    let fates = [
        Fate::Delivered,
        Fate::Unroutable,
        Fate::Nack,
        Fate::Delivered,
    ];
    let outcomes = outcomes_of(&fates, BatchEnd::Complete).unwrap();
    assert_eq!(outcomes[0], SendOutcome::Delivered);
    assert_eq!(outcomes[1], SendOutcome::Permanent(UNROUTABLE.to_string()));
    // A nack keeps the connection and the order: the pump retries.
    assert_eq!(outcomes[2], SendOutcome::Retry("broker_nack".to_string()));
    assert_eq!(outcomes[3], SendOutcome::Delivered);
}

#[test]
fn a_deadline_leaves_unconfirmed_messages_transient_or_retry_when_blocked() {
    let fates = [Fate::Delivered, Fate::Lost, Fate::Lost];
    let plain = outcomes_of(&fates, BatchEnd::Deadline { blocked: false }).unwrap();
    assert_eq!(plain[0], SendOutcome::Delivered);
    // Transient: the pump marks the connection suspect.
    assert!(matches!(plain[1], SendOutcome::Transient(_)));
    assert!(matches!(plain[2], SendOutcome::Transient(_)));
    let blocked = outcomes_of(&fates, BatchEnd::Deadline { blocked: true }).unwrap();
    assert_eq!(
        blocked[1],
        SendOutcome::Retry("broker_blocked".to_string()),
        "a blocked broker is waited out, not reconnected"
    );
}

#[test]
fn a_route_scope_channel_close_keeps_what_was_confirmed() {
    let fates = [Fate::Delivered, Fate::Delivered, Fate::Lost, Fate::Lost];
    let outcomes =
        outcomes_of(&fates, BatchEnd::ChannelClosed(FaultKind::ExchangeNotFound)).unwrap();
    assert_eq!(outcomes[0], SendOutcome::Delivered);
    assert_eq!(outcomes[1], SendOutcome::Delivered);
    assert_eq!(
        outcomes[2],
        SendOutcome::Retry("exchange_not_found".to_string())
    );
    // Nothing confirmed: the `Err` contract holds, with the route's scope.
    let none = [Fate::Lost; 3];
    let error =
        outcomes_of(&none, BatchEnd::ChannelClosed(FaultKind::ExchangeNotFound)).unwrap_err();
    assert_eq!(
        (error.code.as_str(), error.class, error.scope),
        ("exchange_not_found", ErrorClass::Config, ErrorScope::Route)
    );
}

#[test]
fn a_connection_scope_close_is_an_error_even_when_some_were_confirmed() {
    let fates = [Fate::Delivered, Fate::Lost];
    let error = outcomes_of(&fates, BatchEnd::ChannelClosed(FaultKind::Closed)).unwrap_err();
    assert_eq!(
        (error.code.as_str(), error.class, error.scope),
        ("closed", ErrorClass::Transient, ErrorScope::Connection)
    );
    // A handshake fault that follows a working connection is ridden out.
    let error = outcomes_of(&fates, BatchEnd::ChannelClosed(FaultKind::TlsHandshake)).unwrap_err();
    assert_eq!(error.class, ErrorClass::Transient);
}

// ---------------------------------------------------------------------------
// Out: the one-pass publish
// ---------------------------------------------------------------------------

/// A future that is pending at its first poll and ready at the second, like
/// `basic_publish` (it queues its frames, then waits for the write), and that
/// writes its index to `log` at every poll.
struct TwoPolls {
    index: usize,
    polls: usize,
    log: std::sync::Arc<std::sync::Mutex<Vec<usize>>>,
}

impl std::future::Future for TwoPolls {
    type Output = usize;

    fn poll(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<usize> {
        self.polls += 1;
        self.log.lock().unwrap().push(self.index);
        if self.polls < 2 {
            cx.waker().wake_by_ref();
            std::task::Poll::Pending
        } else {
            std::task::Poll::Ready(self.index)
        }
    }
}

#[tokio::test]
async fn a_batch_is_polled_once_in_order_before_anything_waits() {
    let log = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let mut futures: Vec<std::pin::Pin<Box<dyn std::future::Future<Output = usize> + Send>>> = (0
        ..50)
        .map(|index| {
            Box::pin(TwoPolls {
                index,
                polls: 0,
                log: log.clone(),
            }) as std::pin::Pin<Box<dyn std::future::Future<Output = usize> + Send>>
        })
        .collect();
    let done = poll_each_once(&mut futures).await;
    // Every future was polled exactly once, in batch order, and none had to
    // be woken for another round before the pass ended.
    assert_eq!(*log.lock().unwrap(), (0..50).collect::<Vec<_>>());
    assert!(done.iter().all(Option::is_none), "all still waiting");
    // What waits is then awaited together.
    let results = futures::future::join_all(futures).await;
    assert_eq!(results, (0..50).collect::<Vec<_>>());
}

#[tokio::test]
async fn futures_that_are_ready_at_the_first_poll_are_collected_by_the_pass() {
    let mut futures: Vec<std::pin::Pin<Box<dyn std::future::Future<Output = u32> + Send>>> = vec![
        Box::pin(async { 7 }),
        Box::pin(std::future::pending()),
        Box::pin(async { 9 }),
    ];
    let done = poll_each_once(&mut futures).await;
    assert_eq!(done, vec![Some(7), None, Some(9)]);
}

// ---------------------------------------------------------------------------
// A wait for the broker ends when the connection is down
// ---------------------------------------------------------------------------

mod lost_connection {
    use super::*;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::time::Duration;
    use tokio::time::Instant;

    const TICK: Duration = Duration::from_millis(250);
    const GRACE: Duration = Duration::from_secs(1);

    #[tokio::test(start_paused = true)]
    async fn a_wait_that_finishes_is_done_and_never_severs() {
        let severed = AtomicUsize::new(0);
        let waited = wait_unless_lost(
            async { 5 },
            Instant::now() + Duration::from_secs(30),
            || true,
            || {
                severed.fetch_add(1, Ordering::SeqCst);
            },
            TICK,
            GRACE,
        )
        .await;
        assert_eq!(waited, Waited::Done(5));
        assert_eq!(severed.load(Ordering::SeqCst), 0);
    }

    #[tokio::test(start_paused = true)]
    async fn a_live_connection_waits_for_the_deadline_and_no_longer() {
        let started = Instant::now();
        let waited = wait_unless_lost(
            std::future::pending::<()>(),
            started + Duration::from_secs(30),
            || true,
            || panic!("a live connection is never severed"),
            TICK,
            GRACE,
        )
        .await;
        assert_eq!(waited, Waited::Deadline);
        assert_eq!(started.elapsed(), Duration::from_secs(30));
    }

    /// The case that was lost against a frozen broker: lapin says the
    /// connection is down, and the calls it holds are never failed.
    #[tokio::test(start_paused = true)]
    async fn a_down_connection_ends_the_wait_a_tick_and_a_grace_later_not_at_the_deadline() {
        let started = Instant::now();
        let down = AtomicBool::new(false);
        let severed = AtomicUsize::new(0);
        let watching = wait_unless_lost(
            std::future::pending::<()>(),
            started + Duration::from_secs(30),
            || !down.load(Ordering::SeqCst),
            || {
                severed.fetch_add(1, Ordering::SeqCst);
            },
            TICK,
            GRACE,
        );
        let flip = async {
            tokio::time::sleep(Duration::from_secs(10)).await;
            down.store(true, Ordering::SeqCst);
        };
        let (waited, ()) = tokio::join!(watching, flip);
        assert_eq!(waited, Waited::Lost);
        assert_eq!(severed.load(Ordering::SeqCst), 1, "severed once");
        let took = started.elapsed();
        assert!(
            took >= Duration::from_secs(10) + GRACE
                && took <= Duration::from_secs(10) + TICK + GRACE,
            "ended {took:?} after the start, not at the 30 s deadline"
        );
    }

    /// Severing wakes lapin, which fails its calls: the wait then ends with
    /// their answer, at once, not after the grace.
    #[tokio::test(start_paused = true)]
    async fn a_wait_that_fails_after_the_sever_returns_its_own_answer() {
        let started = Instant::now();
        let down = AtomicBool::new(false);
        let woken = tokio::sync::Notify::new();
        let watching = wait_unless_lost(
            async {
                woken.notified().await;
                "the connection was aborted"
            },
            started + Duration::from_secs(30),
            || !down.load(Ordering::SeqCst),
            || woken.notify_one(),
            TICK,
            GRACE,
        );
        let flip = async {
            tokio::time::sleep(Duration::from_secs(10)).await;
            down.store(true, Ordering::SeqCst);
        };
        let (waited, ()) = tokio::join!(watching, flip);
        assert_eq!(waited, Waited::Done("the connection was aborted"));
        assert!(started.elapsed() <= Duration::from_secs(10) + TICK);
    }
}

// ---------------------------------------------------------------------------
// Out: what is built for a message
// ---------------------------------------------------------------------------

fn message(destination: Option<&str>) -> OutMessage {
    OutMessage {
        destination: destination.map(str::to_string),
        key: None,
        partition: 0,
        headers: vec![(
            "x-binary".to_string(),
            Bytes::from_static(&[0, 255, 1, 0x80]),
        )],
        payload: Bytes::from_static(b"body"),
        content_type: Some("application/json".to_string()),
        correlation_id: Some("corr-1".to_string()),
        msg_id: "inst/topic/0/42".to_string(),
    }
}

fn settings(exchange: &str, key: &str) -> OutSettings {
    OutSettings {
        exchange: exchange.to_string(),
        routing_key: key.to_string(),
        mandatory: true,
    }
}

#[test]
fn a_message_is_persistent_carries_its_ids_and_keeps_binary_headers_intact() {
    let msg = message(None);
    let prepared = prepare(&settings("ex", "route.key"), &msg).unwrap();
    assert_eq!(prepared.exchange.as_str(), "ex");
    assert_eq!(prepared.routing_key.as_str(), "route.key");
    assert_eq!(prepared.payload, b"body");
    let props = &prepared.properties;
    assert_eq!(*props.delivery_mode(), Some(2));
    assert_eq!(
        props.message_id().as_ref().map(|s| s.as_str()),
        Some("inst/topic/0/42")
    );
    assert_eq!(
        props.content_type().as_ref().map(|s| s.as_str()),
        Some("application/json")
    );
    assert_eq!(
        props.correlation_id().as_ref().map(|s| s.as_str()),
        Some("corr-1")
    );
    let headers = props.headers().clone().unwrap();
    // Binary-safe: the bytes are carried as they are, no base64.
    match headers.inner().get("x-binary") {
        Some(lapin::types::AMQPValue::LongString(s)) => {
            assert_eq!(s.as_bytes(), &[0, 255, 1, 0x80])
        }
        other => panic!("{other:?}"),
    }
    // The message id travels as a header too (the receiver's dedup key).
    match headers.inner().get("tf-msg-id") {
        Some(lapin::types::AMQPValue::LongString(s)) => {
            assert_eq!(s.as_bytes(), b"inst/topic/0/42")
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn the_destination_of_the_mapping_beats_the_routes_routing_key() {
    let msg = message(Some("from.cel"));
    let prepared = prepare(&settings("ex", "route.key"), &msg).unwrap();
    assert_eq!(prepared.routing_key.as_str(), "from.cel");
    // With the default exchange the key is the queue name.
    let prepared = prepare(&settings("", ""), &msg).unwrap();
    assert_eq!(
        (prepared.exchange.as_str(), prepared.routing_key.as_str()),
        ("", "from.cel")
    );
}

#[test]
fn what_the_wire_cannot_carry_refuses_that_message_only() {
    let long = "k".repeat(256);
    // A routing key, a content type, a header name or a message id over 255
    // bytes.
    let msg = message(Some(&long));
    assert!(prepare(&settings("", ""), &msg).is_err());
    let mut msg = message(None);
    msg.content_type = Some(long.clone());
    assert!(prepare(&settings("", "k"), &msg).is_err());
    let mut msg = message(None);
    msg.headers.push((long.clone(), Bytes::from_static(b"v")));
    assert!(prepare(&settings("", "k"), &msg).is_err());
    let mut msg = message(None);
    msg.msg_id = long.clone();
    assert!(prepare(&settings("", "k"), &msg).is_err());
    // A correlation id over 255 bytes is not refused: it travels as a header.
    let mut msg = message(None);
    msg.correlation_id = Some(long.clone());
    let prepared = prepare(&settings("", "k"), &msg).unwrap();
    assert!(prepared.properties.correlation_id().is_none());
    match prepared
        .properties
        .headers()
        .clone()
        .unwrap()
        .inner()
        .get("correlation-id")
    {
        Some(lapin::types::AMQPValue::LongString(s)) => assert_eq!(s.as_bytes(), long.as_bytes()),
        other => panic!("{other:?}"),
    }
    // The text of the refusal never quotes the value.
    let error = prepare(&settings("", ""), &message(Some(&long)))
        .err()
        .unwrap();
    assert!(!error.contains(&long));
}

// ---------------------------------------------------------------------------
// In: tokens, the acknowledgement planner, headers
// ---------------------------------------------------------------------------

#[test]
fn a_token_carries_the_generation_and_the_delivery_tag() {
    let token = pack_token(3, 41);
    assert_eq!(unpack_token(token), (3, 41));
    // The same delivery tag of two channels never makes the same token.
    assert_ne!(pack_token(1, 7), pack_token(2, 7));
    // The largest tag that fits survives; a generation wraps instead of
    // overflowing into the tag.
    let tag = (1u64 << 40) - 1;
    assert_eq!(unpack_token(pack_token(5, tag)), (5, tag));
    assert_eq!(unpack_token(pack_token((1 << 24) + 2, 9)), (2, 9));
}

fn planner_with(tags: std::ops::RangeInclusive<u64>) -> AckPlanner {
    let mut planner = AckPlanner::default();
    for tag in tags {
        planner.delivered(tag);
    }
    planner
}

fn op(tag: u64, multiple: bool) -> AckOp {
    AckOp { tag, multiple }
}

#[test]
fn the_front_run_of_the_queue_is_one_multiple_ack() {
    let mut planner = planner_with(1..=10);
    assert_eq!(planner.plan(&[1, 2, 3, 4]), vec![op(4, true)]);
    // A run of one is a plain ack.
    assert_eq!(planner.plan(&[5]), vec![op(5, false)]);
    assert_eq!(planner.plan(&[6, 7, 8, 9, 10]), vec![op(10, true)]);
    assert!(planner.is_empty());
}

#[test]
fn a_run_with_a_gap_is_one_ack_per_tag_never_a_multiple() {
    let mut planner = planner_with(1..=10);
    // Tag 1 is still outstanding: a multiple ack of 4 would settle it too.
    assert_eq!(
        planner.plan(&[2, 3, 4]),
        vec![op(2, false), op(3, false), op(4, false)]
    );
    // Resolving the front afterwards is the front run again.
    assert_eq!(planner.plan(&[1]), vec![op(1, false)]);
    assert_eq!(planner.plan(&[5, 6]), vec![op(6, true)]);
}

#[test]
fn a_tag_the_planner_does_not_hold_is_never_sent() {
    let mut planner = planner_with(1..=5);
    assert_eq!(planner.plan(&[1, 2]), vec![op(2, true)]);
    // 1 and 2 are settled already; 99 never was delivered. The broker would
    // close the channel on either.
    assert_eq!(planner.plan(&[1, 2, 99]), Vec::<AckOp>::new());
    assert_eq!(planner.plan(&[3, 3, 5]), vec![op(3, false), op(5, false)]);
    assert_eq!(planner.plan(&[]), Vec::<AckOp>::new());
}

#[test]
fn clearing_the_planner_forgets_what_a_closed_channel_held() {
    let mut planner = planner_with(1..=3);
    planner.clear();
    assert!(planner.is_empty());
    assert_eq!(planner.plan(&[1, 2, 3]), Vec::<AckOp>::new());
}

use lapin::types::{AMQPValue, FieldArray, FieldTable, LongString, ShortString};

fn table(entries: Vec<(&str, AMQPValue)>) -> FieldTable {
    let mut table = FieldTable::default();
    for (name, value) in entries {
        table.insert(ShortString::from(name), value);
    }
    table
}

#[test]
fn scalar_header_values_become_text_and_strings_stay_bytes() {
    let text = |v: AMQPValue| String::from_utf8(header_bytes(&v).to_vec()).unwrap();
    assert_eq!(text(AMQPValue::Boolean(true)), "true");
    assert_eq!(text(AMQPValue::ShortShortInt(-5)), "-5");
    assert_eq!(text(AMQPValue::LongUInt(4_000_000_000)), "4000000000");
    assert_eq!(text(AMQPValue::LongLongInt(-9_000_000_000)), "-9000000000");
    assert_eq!(text(AMQPValue::Timestamp(1_700_000_000)), "1700000000");
    assert_eq!(text(AMQPValue::Double(1.5)), "1.5");
    assert_eq!(text(AMQPValue::Void), "");
    assert_eq!(
        header_bytes(&AMQPValue::LongString(LongString::from(vec![0u8, 255, 7]))).to_vec(),
        vec![0u8, 255, 7],
        "a long string is carried as the bytes it is"
    );
    assert_eq!(
        header_bytes(&AMQPValue::ShortString(ShortString::from("short"))).to_vec(),
        b"short"
    );
}

#[test]
fn a_decimal_header_keeps_its_scale() {
    let decimal = |value, scale| {
        String::from_utf8(
            header_bytes(&AMQPValue::DecimalValue(lapin::types::DecimalValue {
                scale,
                value,
            }))
            .to_vec(),
        )
        .unwrap()
    };
    assert_eq!(decimal(12345, 2), "123.45");
    assert_eq!(decimal(5, 3), "0.005");
    assert_eq!(decimal(7, 0), "7");
    assert_eq!(decimal((-250i32) as u32, 1), "-25.0");
}

#[test]
fn a_table_and_an_array_header_are_json() {
    let nested = AMQPValue::FieldTable(table(vec![
        ("n", AMQPValue::LongInt(3)),
        ("s", AMQPValue::LongString(LongString::from("x"))),
        (
            "list",
            AMQPValue::FieldArray(FieldArray::from(vec![
                AMQPValue::Boolean(false),
                AMQPValue::LongInt(9),
            ])),
        ),
    ]));
    let json: Value = serde_json::from_slice(&header_bytes(&nested)).unwrap();
    assert_eq!(json, json!({"n": 3, "s": "x", "list": [false, 9]}));
    let array = AMQPValue::FieldArray(FieldArray::from(vec![
        AMQPValue::LongString(LongString::from("a")),
        AMQPValue::Void,
    ]));
    let json: Value = serde_json::from_slice(&header_bytes(&array)).unwrap();
    assert_eq!(json, json!(["a", null]));
}

#[test]
fn x_death_arrives_as_a_json_list_of_its_tables() {
    // What RabbitMQ writes when a dead-lettered message comes back.
    let death = AMQPValue::FieldArray(FieldArray::from(vec![AMQPValue::FieldTable(table(vec![
        ("count", AMQPValue::LongLongInt(2)),
        (
            "reason",
            AMQPValue::LongString(LongString::from("rejected")),
        ),
        (
            "queue",
            AMQPValue::LongString(LongString::from("tf.with-dlx")),
        ),
        ("time", AMQPValue::Timestamp(1_700_000_000)),
        (
            "routing-keys",
            AMQPValue::FieldArray(FieldArray::from(vec![AMQPValue::LongString(
                LongString::from("k"),
            )])),
        ),
    ]))]));
    let json: Value = serde_json::from_slice(&header_bytes(&death)).unwrap();
    assert_eq!(
        json,
        json!([{
            "count": 2,
            "reason": "rejected",
            "queue": "tf.with-dlx",
            "time": 1_700_000_000u64,
            "routing-keys": ["k"],
        }])
    );
}

fn delivery(
    tag: u64,
    redelivered: bool,
    properties: lapin::BasicProperties,
    data: &[u8],
) -> lapin::message::Delivery {
    let mut delivery = lapin::message::Delivery::mock(
        tag,
        ShortString::from("ex"),
        ShortString::from("rk"),
        redelivered,
        data.to_vec(),
    );
    delivery.properties = properties;
    delivery
}

#[test]
fn a_delivery_becomes_a_message_with_its_origin_and_flags() {
    let properties = lapin::BasicProperties::default()
        .with_message_id(ShortString::from("pub-1"))
        .with_content_type(ShortString::from("text/plain"))
        .with_correlation_id(ShortString::from("corr"))
        .with_headers(table(vec![(
            "app",
            AMQPValue::LongString(LongString::from("v")),
        )]));
    let d = delivery(8, true, properties, b"payload");
    let m = delivery_to_message(d, pack_token(2, 8), "mq.example", "/tf", "orders", || {
        unreachable!("the publisher set a message id")
    });
    assert_eq!(m.source, "amqp://mq.example/tf/orders");
    assert_eq!(m.src_id, "pub-1");
    assert_eq!(m.key.as_deref(), Some(&b"pub-1"[..]));
    assert_eq!(m.payload.as_ref(), b"payload");
    assert_eq!(m.correlation_id.as_deref(), Some("corr"));
    assert_eq!(unpack_token(m.token), (2, 8));
    let header = |name: &str| {
        m.headers
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, v)| String::from_utf8_lossy(v).into_owned())
    };
    assert_eq!(header("app").as_deref(), Some("v"));
    assert_eq!(header("content-type").as_deref(), Some("text/plain"));
    assert_eq!(header("amqp.exchange").as_deref(), Some("ex"));
    assert_eq!(header("amqp.routing_key").as_deref(), Some("rk"));
    assert_eq!(header("amqp.redelivered").as_deref(), Some("1"));
}

#[test]
fn a_delivery_without_a_message_id_gets_a_generated_one_and_no_key() {
    let d = delivery(1, false, lapin::BasicProperties::default(), b"x");
    let m = delivery_to_message(d, pack_token(1, 1), "h", "/", "q", || {
        "q#boot-0".to_string()
    });
    assert_eq!(m.src_id, "q#boot-0");
    assert!(m.key.is_none());
    assert_eq!(m.source, "amqp://h//q", "the root vhost keeps its slash");
    assert!(
        m.headers.iter().all(|(n, _)| n != "amqp.redelivered"),
        "a first delivery carries no redelivered mark"
    );
}

// ---------------------------------------------------------------------------
// TLS: the name the driver sends and the pin it holds to
// ---------------------------------------------------------------------------

/// Every test that opens a lapin connection holds this lock while it does:
/// `io_threads` counts the `lapin-io-loop` threads of the whole process, and a
/// connection opened by a test that runs in parallel would disturb the count.
static LAPIN_CONNECTIONS: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

mod tls_wire {
    use std::collections::BTreeMap;
    use std::sync::Arc;

    use rustls::pki_types::PrivateKeyDer;
    use tokio::net::TcpListener;

    use super::super::amqp::AmqpDriverFactory;
    use super::super::driver::{DriverFactory, DriverSpec, ResolvedHost};
    use super::super::model::{BridgeKind, BridgeSecret};
    use super::super::tls::{build_client_config, TlsSettings};
    use super::*;

    pub(super) struct Pki {
        pub(super) cert_pem: String,
        key_pem: String,
    }

    pub(super) fn pki(name: &str) -> Pki {
        let certified = rcgen::generate_simple_self_signed(vec![name.to_string()]).unwrap();
        Pki {
            cert_pem: certified.cert.pem(),
            key_pem: certified.signing_key.serialize_pem(),
        }
    }

    /// A TLS server that completes one handshake and records the server name
    /// of the ClientHello, then says nothing (a silent AMQP broker).
    async fn serve_recording(
        server: &Pki,
    ) -> (u16, tokio::sync::oneshot::Receiver<Option<String>>) {
        let key = PrivateKeyDer::try_from(
            rustls_pemfile::private_key(&mut server.key_pem.as_bytes())
                .unwrap()
                .unwrap()
                .secret_der()
                .to_vec(),
        )
        .unwrap();
        let certs: Vec<_> = rustls_pemfile::certs(&mut server.cert_pem.as_bytes())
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
            let (sock, _) = listener.accept().await.unwrap();
            let start =
                tokio_rustls::LazyConfigAcceptor::new(rustls::server::Acceptor::default(), sock)
                    .await
                    .unwrap();
            let name = start.client_hello().server_name().map(str::to_string);
            let _ = tx.send(name);
            // Finish the handshake and hold the stream: the client then waits
            // for an AMQP greeting that never comes.
            let _stream = start.into_stream(config).await;
            tokio::time::sleep(Duration::from_secs(5)).await;
        });
        (port, rx)
    }

    pub(super) fn spec(port: u16, host: &str, tls: serde_json::Value) -> DriverSpec {
        let tls_settings = TlsSettings::from_json(tls.as_object().unwrap()).unwrap();
        let mut secrets = BTreeMap::new();
        secrets.insert("password".to_string(), BridgeSecret::new("x".to_string()));
        DriverSpec {
            kind: BridgeKind::Amqp,
            instance_id: "inst".into(),
            bridge_id: "bridge".into(),
            endpoint: json!({"hosts": [format!("{host}:{port}")], "connect_timeout_ms": 1500})
                .as_object()
                .cloned()
                .unwrap(),
            auth: json!({"mechanism": "plain", "username": "u"})
                .as_object()
                .cloned()
                .unwrap(),
            limits: Default::default(),
            tls: build_client_config(&tls_settings, None).unwrap(),
            secrets,
            addresses: vec![ResolvedHost {
                host: host.to_string(),
                addrs: vec![std::net::SocketAddr::from(([127, 0, 0, 1], port))],
            }],
            env: tentaflow_protocol::environment::NodeEnvironment::Dev,
            cursor: None,
        }
    }

    #[tokio::test]
    async fn the_configured_host_name_is_sent_as_sni_not_the_address() {
        let _serial = super::LAPIN_CONNECTIONS.lock().await;
        let server = pki("mq.example.test");
        let (port, sni) = serve_recording(&server).await;
        let spec = spec(
            port,
            "mq.example.test",
            json!({"mode": "server", "ca_pem": server.cert_pem}),
        );
        // The handshake passes, then the silent broker times the open out.
        let err = AmqpDriverFactory::new().connect(&spec).await.err().unwrap();
        assert_eq!(err.code, "timeout", "{err:?}");
        assert_eq!(sni.await.unwrap().as_deref(), Some("mq.example.test"));
    }

    #[tokio::test]
    async fn the_tls_server_name_overrides_the_host_for_sni_and_for_verification() {
        let _serial = super::LAPIN_CONNECTIONS.lock().await;
        let server = pki("broker.internal.test");
        let (port, sni) = serve_recording(&server).await;
        let spec = spec(
            port,
            "10.0.0.5",
            json!({
                "mode": "server",
                "ca_pem": server.cert_pem,
                "server_name": "broker.internal.test",
            }),
        );
        let err = AmqpDriverFactory::new().connect(&spec).await.err().unwrap();
        assert_eq!(err.code, "timeout", "{err:?}");
        assert_eq!(sni.await.unwrap().as_deref(), Some("broker.internal.test"));
    }

    #[tokio::test]
    async fn a_pin_that_does_not_match_still_refuses_after_the_name_is_sent() {
        let _serial = super::LAPIN_CONNECTIONS.lock().await;
        let server = pki("mq.example.test");
        let (port, sni) = serve_recording(&server).await;
        let spec = spec(
            port,
            "mq.example.test",
            json!({
                "mode": "server",
                "ca_pem": server.cert_pem,
                "pin_sha256": "ab".repeat(32),
            }),
        );
        let err = AmqpDriverFactory::new().connect(&spec).await.err().unwrap();
        assert_eq!(err.code, "tls_certificate", "{err:?}");
        assert_eq!(sni.await.unwrap().as_deref(), Some("mq.example.test"));
    }

    #[tokio::test]
    async fn a_certificate_for_another_name_is_refused() {
        let _serial = super::LAPIN_CONNECTIONS.lock().await;
        let server = pki("someone.else.test");
        let (port, _sni) = serve_recording(&server).await;
        let spec = spec(
            port,
            "mq.example.test",
            json!({"mode": "server", "ca_pem": server.cert_pem}),
        );
        let err = AmqpDriverFactory::new().connect(&spec).await.err().unwrap();
        assert_eq!(err.code, "tls_certificate", "{err:?}");
    }
}

// ---------------------------------------------------------------------------
// A connect that times out leaves no IO thread behind
// ---------------------------------------------------------------------------

/// The number of threads of this process named `lapin-io-loop`.
#[cfg(target_os = "linux")]
fn io_threads() -> usize {
    std::fs::read_dir("/proc/self/task")
        .unwrap()
        .filter_map(|entry| std::fs::read_to_string(entry.ok()?.path().join("comm")).ok())
        .filter(|name| name.trim() == "lapin-io-loop")
        .count()
}

/// The same count on macOS: `proc_pidinfo` lists the thread handles of the
/// process and names each one.
#[cfg(target_os = "macos")]
fn io_threads() -> usize {
    use std::mem::size_of;

    // Not in the `libc` crate: PROC_PIDLISTTHREADS (the thread handles).
    const PROC_PIDLISTTHREADS: libc::c_int = 6;
    // SAFETY: getpid has no preconditions.
    let pid = unsafe { libc::getpid() };
    let mut handles = vec![0u64; 4096];
    // SAFETY: the buffer is `handles.len() * 8` bytes of writable memory, and
    // the size passed is exactly that.
    let bytes = unsafe {
        libc::proc_pidinfo(
            pid,
            PROC_PIDLISTTHREADS,
            0,
            handles.as_mut_ptr().cast(),
            (handles.len() * size_of::<u64>()) as libc::c_int,
        )
    };
    assert!(bytes > 0, "proc_pidinfo(PROC_PIDLISTTHREADS) failed");
    let count = bytes as usize / size_of::<u64>();
    handles[..count]
        .iter()
        .filter(|handle| {
            // SAFETY: an all-zero `proc_threadinfo` is a valid value (integers
            // and a char array).
            let mut info: libc::proc_threadinfo = unsafe { std::mem::zeroed() };
            // SAFETY: `info` is `size_of::<proc_threadinfo>()` writable bytes.
            let got = unsafe {
                libc::proc_pidinfo(
                    pid,
                    libc::PROC_PIDTHREADINFO,
                    **handle,
                    (&mut info as *mut libc::proc_threadinfo).cast(),
                    size_of::<libc::proc_threadinfo>() as libc::c_int,
                )
            };
            let name: Vec<u8> = info
                .pth_name
                .iter()
                .take_while(|c| **c != 0)
                .map(|c| *c as u8)
                .collect();
            got as usize == size_of::<libc::proc_threadinfo>() && name == b"lapin-io-loop"
        })
        .count()
}

/// A peer that accepts the connection and never says a word, TLS or not, must
/// not leave the connection's IO thread (and its socket) behind once the
/// connect timeout has passed. The peer holds its end open, so only the
/// driver's own shutdown of the socket can end the thread.
#[cfg(any(target_os = "linux", target_os = "macos"))]
mod io_threads_left_behind {
    use super::tls_wire::{pki, spec};
    use super::*;
    use crate::bus::bridge::amqp::AmqpDriverFactory;
    use crate::bus::bridge::driver::DriverFactory;

    async fn silent_peer() -> (u16, tokio::task::JoinHandle<()>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let held = tokio::spawn(async move {
            let mut sockets = Vec::new();
            while let Ok((socket, _)) = listener.accept().await {
                sockets.push(socket);
            }
        });
        (port, held)
    }

    /// Waits until the count has not changed for half a second. A test that
    /// held the lock before this one may have left a thread that is still
    /// shutting down: counted in `before` and gone mid-attempt, it would hide
    /// the thread this attempt starts.
    async fn settled_io_threads() -> usize {
        let mut count = io_threads();
        let mut unchanged = 0;
        for _ in 0..200 {
            if unchanged >= 10 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
            let now = io_threads();
            unchanged = if now == count { unchanged + 1 } else { 0 };
            count = now;
        }
        count
    }

    async fn the_thread_comes_and_goes(tls: Option<serde_json::Value>) {
        let _serial = LAPIN_CONNECTIONS.lock().await;
        let (port, held) = silent_peer().await;
        let tls_given = tls.is_some();
        let mut spec = spec(port, "127.0.0.1", tls.unwrap_or(json!({"mode": "off"})));
        assert_eq!(spec.tls.is_some(), tls_given);
        spec.endpoint
            .insert("connect_timeout_ms".to_string(), json!(1000));
        let spec = std::sync::Arc::new(spec);
        let before = settled_io_threads().await;
        for attempt in 0..3 {
            let spec = spec.clone();
            let connecting = tokio::spawn(async move {
                AmqpDriverFactory::new().connect(&spec).await.err().unwrap()
            });
            // The IO thread starts with the attempt, long before the timeout.
            let mut mid = io_threads();
            for _ in 0..40 {
                if mid > before {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
                mid = io_threads();
            }
            assert!(
                mid > before,
                "attempt {attempt}: no IO thread appeared mid-connect ({mid}, {before} before)"
            );
            let error = connecting.await.unwrap();
            assert_eq!(error.code, "timeout", "attempt {attempt}: {error:?}");
            let mut left = io_threads();
            for _ in 0..50 {
                if left <= before {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
                left = io_threads();
            }
            assert!(
                left <= before,
                "attempt {attempt}: {left} IO threads left, {before} before"
            );
        }
        held.abort();
    }

    #[tokio::test]
    async fn a_silent_broker_leaves_no_io_thread_behind() {
        the_thread_comes_and_goes(None).await;
    }

    #[tokio::test]
    async fn a_tls_peer_that_never_answers_the_client_hello_leaves_no_io_thread_behind() {
        let server = pki("silent.example.test");
        the_thread_comes_and_goes(Some(json!({"mode": "server", "ca_pem": server.cert_pem}))).await;
    }
}

#[test]
fn a_probe_names_the_place_its_route_needs() {
    let queue = |name: &str, create: bool| {
        Ok(Some(ProbeTarget::Queue {
            name: name.to_string(),
            create,
        }))
    };
    // An in route: its queue, created when the route says so.
    assert_eq!(
        probe_target(&json!({"queue": "q-in"})),
        queue("q-in", false)
    );
    assert_eq!(
        probe_target(&json!({"queue": "q-in", "create_queue": true})),
        queue("q-in", true)
    );
    // An out route: its exchange, or on the default exchange the queue of its key.
    assert_eq!(
        probe_target(&json!({"exchange": "ex", "routing_key": "k"})),
        Ok(Some(ProbeTarget::Exchange("ex".to_string())))
    );
    assert_eq!(
        probe_target(&json!({"routing_key": "q-out"})),
        queue("q-out", false)
    );
    // Nothing to check when a destination expression decides.
    assert_eq!(probe_target(&json!({})), Ok(None));
    let bad = probe_target(&json!({"routing_key": 7})).unwrap_err();
    assert_eq!(
        (bad.code.as_str(), bad.scope),
        ("route_invalid", ErrorScope::Route)
    );
}
