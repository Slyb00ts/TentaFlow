// =============================================================================
// File: bus/bridge/test_connection.rs - "Sprawdz polaczenie", step by step
// =============================================================================
// PLAN-M5-MOSTKI section 15. Tries what a bridge would do to connect, from
// this node, and says per step what happened as stable tokens the UI turns into
// words. It changes nothing and sends no message. A step's `detail` holds only
// facts that are safe to show (a count, a date); text a broker or the system
// returned is never passed on, because it may quote what was sent to it.
//
// Until a driver is registered for the kind, the answer is a plain
// `driver_unavailable` step and the later steps are `skipped`: a test never
// reports success for a connection it did not try.
// =============================================================================

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use tentaflow_protocol::environment::NodeEnvironment;

use super::addr_guard;
use super::driver::{
    DriverError, DriverFactory, DriverRoute, DriverSpec, ErrorClass, PlaceState, ResolvedHost,
};
use super::mapping::RouteMapping;
use super::model::{BridgeConfig, BridgeKind, BridgeSecret, RouteDirection};
use super::supervisor::parse_hosts;
use super::tls::{self, TlsSettings};

/// Longest a single step may take.
const STEP_TIMEOUT: Duration = Duration::from_secs(15);
/// Longest the whole test may take: several hosts must not add up to minutes.
const TOTAL_DEADLINE: Duration = Duration::from_secs(30);

/// A part of a configuration that does not parse, found before anything
/// connects (and when a bridge is saved).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConfigFault {
    Tls,
    /// A route's mapping, loop guard or on-reject section.
    Mapping,
    /// What the driver of the kind refuses: the setting and why.
    Driver {
        field: String,
        code: &'static str,
        message: String,
    },
}

impl ConfigFault {
    /// The stable code a save is refused with.
    pub fn code(&self) -> &'static str {
        match self {
            Self::Tls => "bus.bridge_tls_invalid",
            Self::Mapping => "bus.bridge_mapping_invalid",
            Self::Driver { .. } => "bus.bridge_invalid",
        }
    }
}

/// The checks only the driver of a kind can make (the shape of its endpoint,
/// auth and routes). Kinds without a driver in this build have none.
fn check_driver(config: &BridgeConfig) -> Result<(), ConfigFault> {
    match config.kind {
        #[cfg(not(any(target_os = "ios", target_os = "android")))]
        super::model::BridgeKind::Mqtt => {
            super::mqtt::validate_config(config).map_err(|e| ConfigFault::Driver {
                field: e.field,
                code: e.code,
                message: e.message,
            })
        }
        #[cfg(not(any(target_os = "ios", target_os = "android")))]
        super::model::BridgeKind::Amqp => {
            super::amqp::validate_config(config).map_err(|e| ConfigFault::Driver {
                field: e.field,
                code: e.code,
                message: e.message,
            })
        }
        #[cfg(not(any(target_os = "ios", target_os = "android")))]
        super::model::BridgeKind::Kafka => {
            super::kafka::validate_config(config).map_err(|e| ConfigFault::Driver {
                field: e.field,
                code: e.code,
                message: e.message,
            })
        }
        #[cfg(any(target_os = "ios", target_os = "android"))]
        _ => Ok(()),
    }
}

/// What the runtime would refuse later (`config_invalid`), caught now: the TLS
/// section and every route's mapping. Shared by the save path and the test.
pub fn check_semantics(config: &BridgeConfig) -> Result<(), ConfigFault> {
    TlsSettings::from_json(&config.tls).map_err(|_| ConfigFault::Tls)?;
    for route in &config.routes {
        RouteMapping::parse(&route.mapping, &route.loop_guard, &route.on_reject)
            .map_err(|_| ConfigFault::Mapping)?;
    }
    check_driver(config)
}

pub const STEP_CONFIG: &str = "config";
pub const STEP_DRIVER: &str = "driver";
pub const STEP_ADDRESS: &str = "address";
pub const STEP_TLS: &str = "tls";
pub const STEP_CONNECT: &str = "connect";
pub const STEP_PLACES: &str = "places";

/// One step of the test.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TestStep {
    pub step: &'static str,
    pub ok: bool,
    pub ms: u32,
    pub message_code: &'static str,
    pub hint_code: &'static str,
    pub detail: String,
}

impl TestStep {
    fn ok(step: &'static str, started: Instant, detail: String) -> Self {
        Self {
            step,
            ok: true,
            ms: elapsed_ms(started),
            message_code: "ok",
            hint_code: "",
            detail,
        }
    }

    fn failed(
        step: &'static str,
        started: Instant,
        message_code: &'static str,
        hint_code: &'static str,
        detail: String,
    ) -> Self {
        Self {
            step,
            ok: false,
            ms: elapsed_ms(started),
            message_code,
            hint_code,
            detail,
        }
    }

    fn skipped(step: &'static str) -> Self {
        Self {
            step,
            ok: false,
            ms: 0,
            message_code: "skipped",
            hint_code: "",
            detail: String::new(),
        }
    }
}

fn elapsed_ms(started: Instant) -> u32 {
    u32::try_from(started.elapsed().as_millis()).unwrap_or(u32::MAX)
}

/// The steps after `done` that did not run.
fn skipped_after(done: &[TestStep]) -> Vec<TestStep> {
    [
        STEP_CONFIG,
        STEP_DRIVER,
        STEP_ADDRESS,
        STEP_TLS,
        STEP_CONNECT,
        STEP_PLACES,
    ]
    .into_iter()
    .filter(|step| !done.iter().any(|d| d.step == *step))
    .map(TestStep::skipped)
    .collect()
}

/// Runs the test. `secrets` are the values to connect with (the stored ones, or
/// the ones typed into a draft).
pub async fn run(
    factory: Arc<dyn DriverFactory>,
    env: NodeEnvironment,
    bridge_id: &str,
    config: &BridgeConfig,
    secrets: BTreeMap<String, BridgeSecret>,
) -> Vec<TestStep> {
    run_within(
        factory,
        env,
        bridge_id,
        config,
        secrets,
        STEP_TIMEOUT,
        TOTAL_DEADLINE,
    )
    .await
}

async fn run_within(
    factory: Arc<dyn DriverFactory>,
    env: NodeEnvironment,
    bridge_id: &str,
    config: &BridgeConfig,
    secrets: BTreeMap<String, BridgeSecret>,
    step_timeout: Duration,
    total: Duration,
) -> Vec<TestStep> {
    let mut steps = Vec::new();
    let deadline = Instant::now() + total;
    // A step never outlives its own limit nor what is left of the whole test.
    let budget = || step_timeout.min(deadline.saturating_duration_since(Instant::now()));

    let started = Instant::now();
    let checked = config.validate().map_err(|_| String::new()).and_then(|()| {
        check_semantics(config).map_err(|fault| match fault {
            ConfigFault::Tls => "section=tls".to_string(),
            ConfigFault::Mapping => "section=mapping".to_string(),
            ConfigFault::Driver { field, .. } => format!("section=driver field={field}"),
        })
    });
    match checked {
        Ok(()) => steps.push(TestStep::ok(STEP_CONFIG, started, String::new())),
        Err(section) => {
            steps.push(TestStep::failed(
                STEP_CONFIG,
                started,
                "config_invalid",
                "fix_configuration",
                section,
            ));
            steps.extend(skipped_after(&steps));
            return steps;
        }
    }

    let started = Instant::now();
    if factory.kinds().contains(&config.kind) {
        steps.push(TestStep::ok(
            STEP_DRIVER,
            started,
            format!("kind={}", config.kind.as_str()),
        ));
    } else {
        steps.push(TestStep::failed(
            STEP_DRIVER,
            started,
            "driver_unavailable",
            "driver_unavailable",
            format!("kind={}", config.kind.as_str()),
        ));
        steps.extend(skipped_after(&steps));
        return steps;
    }

    let started = Instant::now();
    let hosts = match parse_hosts(&config.endpoint) {
        Ok(hosts) => hosts,
        Err(_) => {
            steps.push(TestStep::failed(
                STEP_ADDRESS,
                started,
                "config_invalid",
                "fix_hosts",
                String::new(),
            ));
            steps.extend(skipped_after(&steps));
            return steps;
        }
    };
    let mut resolved = Vec::with_capacity(hosts.len());
    let mut address_count = 0usize;
    for (host, port) in &hosts {
        let lookup =
            tokio::time::timeout(budget(), addr_guard::resolve_checked(host, *port, env)).await;
        match lookup {
            Ok(Ok(addrs)) => {
                address_count += addrs.len();
                resolved.push(ResolvedHost {
                    host: host.clone(),
                    addrs,
                });
            }
            Ok(Err(addr_guard::AddrError::Unresolved)) => {
                steps.push(TestStep::failed(
                    STEP_ADDRESS,
                    started,
                    "address_unresolved",
                    "check_address",
                    format!("hosts={}", hosts.len()),
                ));
                steps.extend(skipped_after(&steps));
                return steps;
            }
            Ok(Err(refused)) => {
                // Loopback (an address or `localhost`) is the one refusal that
                // is only about the environment: the screen says "Dev only".
                let loopback = match &refused {
                    addr_guard::AddrError::Forbidden(ip) => ip.is_loopback(),
                    addr_guard::AddrError::ForbiddenName => true,
                    addr_guard::AddrError::Unresolved => false,
                };
                let detail = if loopback && env != NodeEnvironment::Dev {
                    format!("hosts={} reason=loopback_dev_only", hosts.len())
                } else {
                    format!("hosts={}", hosts.len())
                };
                steps.push(TestStep::failed(
                    STEP_ADDRESS,
                    started,
                    "address_not_allowed",
                    "check_address",
                    detail,
                ));
                steps.extend(skipped_after(&steps));
                return steps;
            }
            Err(_) => {
                steps.push(TestStep::failed(
                    STEP_ADDRESS,
                    started,
                    "address_unresolved",
                    "check_address",
                    format!("hosts={} timeout=1", hosts.len()),
                ));
                steps.extend(skipped_after(&steps));
                return steps;
            }
        }
    }
    steps.push(TestStep::ok(
        STEP_ADDRESS,
        started,
        format!("hosts={} addresses={address_count}", hosts.len()),
    ));

    let started = Instant::now();
    // Reading the system trust store can take a while: not on a worker.
    let tls_json = config.tls.clone();
    let client_key = secrets
        .get("client_key_pem")
        .map(|key| BridgeSecret::new(key.expose().to_string()));
    let built = tokio::task::spawn_blocking(move || {
        TlsSettings::from_json(&tls_json)
            .and_then(|settings| tls::build_client_config(&settings, client_key.as_ref()))
    })
    .await
    .unwrap_or_else(|_| {
        Err(tls::TlsError::Invalid(
            "the TLS setup did not finish".to_string(),
        ))
    });
    let built = match built {
        Ok(built) => built,
        Err(_) => {
            steps.push(TestStep::failed(
                STEP_TLS,
                started,
                "tls_invalid",
                "check_certificates",
                String::new(),
            ));
            steps.extend(skipped_after(&steps));
            return steps;
        }
    };
    let detail = match &built {
        None => "mode=off".to_string(),
        Some(b) => b
            .earliest_not_after_ms
            .map_or_else(String::new, |ms| format!("not_after_ms={ms}")),
    };
    steps.push(TestStep::ok(STEP_TLS, started, detail));

    let started = Instant::now();
    let spec = DriverSpec {
        kind: config.kind,
        instance_id: String::new(),
        bridge_id: bridge_id.to_string(),
        endpoint: config.endpoint.clone(),
        auth: config.auth.clone(),
        limits: config.limits.clone().unwrap_or_default(),
        tls: built,
        secrets,
        addresses: resolved,
        env,
        cursor: None,
    };
    match tokio::time::timeout(budget(), factory.connect(&spec)).await {
        Ok(Ok(driver)) => {
            // What the server announces besides the hosts we were given has
            // to be reachable too: the connect step is not done before.
            let reached = tokio::time::timeout(budget(), driver.check_endpoints()).await;
            match reached {
                Ok(Ok(count)) => {
                    let detail = if count > 0 {
                        format!("brokers={count}")
                    } else {
                        String::new()
                    };
                    steps.push(TestStep::ok(STEP_CONNECT, started, detail));
                    let started = Instant::now();
                    let routes = probe_routes(config);
                    let probed = tokio::time::timeout(budget(), driver.probe(&routes)).await;
                    driver.close().await;
                    steps.push(places_step(probed, started));
                    return steps;
                }
                Ok(Err(fault)) => {
                    driver.close().await;
                    steps.push(connect_failure(
                        started,
                        &fault.error,
                        config.kind,
                        Some(&fault.endpoint),
                    ));
                }
                Err(_) => {
                    driver.close().await;
                    steps.push(TestStep::failed(
                        STEP_CONNECT,
                        started,
                        "connect_failed",
                        "check_server",
                        "timeout=1".to_string(),
                    ));
                }
            }
        }
        Ok(Err(e)) => steps.push(connect_failure(started, &e, config.kind, None)),
        Err(_) => steps.push(TestStep::failed(
            STEP_CONNECT,
            started,
            "connect_failed",
            "check_server",
            "timeout=1".to_string(),
        )),
    }
    steps.extend(skipped_after(&steps));
    steps
}

/// The `connect` step for a connection (or, with `endpoint`, an endpoint the
/// server announced) that failed with `e`.
fn connect_failure(
    started: Instant,
    e: &DriverError,
    kind: BridgeKind,
    endpoint: Option<&str>,
) -> TestStep {
    let (code, hint) = match (e.class, e.code.as_str()) {
        (_, "tls_certificate" | "tls_handshake") => ("tls_invalid", "check_certificates"),
        (ErrorClass::Auth, _) => ("auth_refused", "check_login"),
        (ErrorClass::Config, _) => ("config_invalid", "fix_configuration"),
        (ErrorClass::Unsupported, _) => ("driver_unavailable", "driver_unavailable"),
        (ErrorClass::Transient, _) => ("connect_failed", "check_server"),
    };
    let mut detail = Vec::new();
    if let Some(endpoint) = endpoint {
        detail.push(format!("broker={endpoint}"));
    }
    // The handshake goes to an address: no server name is sent. A failure that
    // may be that is flagged so the screen can say so. AMQP and Kafka send the
    // name, so only MQTT can be missing it.
    if e.code == "tls_handshake" && kind == BridgeKind::Mqtt {
        detail.push("sni=none".to_string());
    } else if e.class == ErrorClass::Config && !e.code.starts_with("tls_") {
        // A refused setting is named by its fixed code (a virtual host the
        // login cannot open, an address the rules refuse), never by what the
        // server said.
        detail.push(format!("code={}", e.code));
    }
    TestStep::failed(STEP_CONNECT, started, code, hint, detail.join(" "))
}

/// The routes whose places the test looks at: the enabled ones only, so a
/// route that is switched off cannot fail the test. An out route with a
/// destination expression loses its static routing key and topic: the
/// expression overrides them, so they name no place that has to exist.
fn probe_routes(config: &BridgeConfig) -> Vec<DriverRoute> {
    config
        .routes
        .iter()
        .filter(|route| route.enabled)
        .map(|route| {
            let mut external = route.external.clone();
            let has_destination = route.direction == RouteDirection::Out
                && route
                    .mapping
                    .get("destination")
                    .is_some_and(|v| !v.is_null());
            if has_destination {
                // The expression overrides the static place of the route: the
                // routing key of AMQP, the topic of Kafka.
                if let Some(map) = external.as_object_mut() {
                    map.remove("routing_key");
                    map.remove("topic");
                }
            }
            DriverRoute {
                route_id: route.route_id.clone(),
                external,
            }
        })
        .collect()
}

/// The `places` step from what the driver's `probe` found. The first route
/// that cannot be used names the failure (`route=<id>`); a driver with no
/// places to check (MQTT) answers with an empty list: ok, detail `none`.
fn places_step(
    probed: Result<Vec<(String, Result<PlaceState, DriverError>)>, tokio::time::error::Elapsed>,
    started: Instant,
) -> TestStep {
    let Ok(found) = probed else {
        return TestStep::failed(
            STEP_PLACES,
            started,
            "connect_failed",
            "check_server",
            "timeout=1".to_string(),
        );
    };
    if found.is_empty() {
        return TestStep::ok(STEP_PLACES, started, "none".to_string());
    }
    let mut will_create = false;
    let mut unverified = false;
    for (route_id, state) in &found {
        match state {
            Ok(PlaceState::Exists) => {}
            Ok(PlaceState::WillCreate) => will_create = true,
            Ok(PlaceState::ExistsRightsUnverified) => unverified = true,
            Err(e) => {
                let (code, hint) = match e.code.as_str() {
                    "exchange_not_found"
                    | "queue_not_found"
                    | "topic_not_found"
                    | "partition_not_found" => ("place_missing", "check_places"),
                    "topic_not_authorized" => ("place_refused", "check_rights"),
                    "queue_locked" => ("queue_locked", "check_places"),
                    "route_invalid" | "config_invalid" | "too_many_partitions" => {
                        ("config_invalid", "fix_configuration")
                    }
                    _ => ("connect_failed", "check_server"),
                };
                return TestStep::failed(
                    STEP_PLACES,
                    started,
                    code,
                    hint,
                    format!("route={route_id}"),
                );
            }
        }
    }
    let mut detail = if will_create {
        "create".to_string()
    } else {
        format!("places={}", found.len())
    };
    if unverified {
        detail.push_str(" rights=unverified");
    }
    TestStep::ok(STEP_PLACES, started, detail)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bus::bridge::driver::{AckToken, InMessage, OutMessage, SendOutcome};
    use crate::bus::bridge::driver::{BridgeDriver, DriverError, DriverRoute, ReceiveLimits};
    use crate::bus::bridge::model::BridgeKind;
    use async_trait::async_trait;
    use serde_json::json;

    type Probed = Vec<(String, Result<PlaceState, DriverError>)>;

    struct Closing(Arc<std::sync::atomic::AtomicBool>, Probed);

    #[async_trait]
    impl BridgeDriver for Closing {
        async fn send(
            &self,
            _: &DriverRoute,
            _: Vec<OutMessage>,
        ) -> Result<Vec<SendOutcome>, DriverError> {
            unreachable!("a test sends nothing")
        }
        async fn receive(
            &self,
            _: &DriverRoute,
            _: ReceiveLimits,
        ) -> Result<Vec<InMessage>, DriverError> {
            unreachable!("a test receives nothing")
        }
        async fn ack(&self, _: &DriverRoute, _: &[AckToken]) -> Result<(), DriverError> {
            Ok(())
        }
        async fn reject(&self, _: &DriverRoute, _: &[AckToken]) -> Result<(), DriverError> {
            Ok(())
        }
        async fn release(&self, _: &DriverRoute) {}
        async fn probe(&self, _: &[DriverRoute]) -> Probed {
            self.1.clone()
        }
        async fn close(&self) {
            self.0.store(true, std::sync::atomic::Ordering::SeqCst);
        }
    }

    struct Factory {
        kinds: Vec<BridgeKind>,
        outcome: Result<(), DriverError>,
        closed: Arc<std::sync::atomic::AtomicBool>,
        probed: Probed,
        saw_password: parking_lot::Mutex<Option<bool>>,
    }

    impl Factory {
        fn new(kinds: Vec<BridgeKind>, outcome: Result<(), DriverError>) -> Arc<Self> {
            Self::probing(kinds, outcome, Vec::new())
        }

        fn probing(
            kinds: Vec<BridgeKind>,
            outcome: Result<(), DriverError>,
            probed: Probed,
        ) -> Arc<Self> {
            Arc::new(Self {
                kinds,
                outcome,
                closed: Arc::new(std::sync::atomic::AtomicBool::new(false)),
                probed,
                saw_password: parking_lot::Mutex::new(None),
            })
        }
    }

    #[async_trait]
    impl DriverFactory for Factory {
        async fn connect(&self, spec: &DriverSpec) -> Result<Arc<dyn BridgeDriver>, DriverError> {
            *self.saw_password.lock() = Some(spec.secrets.contains_key("password"));
            self.outcome.clone().map(|()| {
                Arc::new(Closing(self.closed.clone(), self.probed.clone())) as Arc<dyn BridgeDriver>
            })
        }
        fn kinds(&self) -> Vec<BridgeKind> {
            self.kinds.clone()
        }
    }

    fn config(host: &str) -> BridgeConfig {
        BridgeConfig {
            name: "plant-mqtt".to_string(),
            kind: BridgeKind::Mqtt,
            environment: "dev".to_string(),
            endpoint: json!({"hosts": [host], "port": 1883})
                .as_object()
                .unwrap()
                .clone(),
            tls: serde_json::Map::new(),
            auth: json!({"username": "svc"}).as_object().unwrap().clone(),
            limits: None,
            routes: vec![],
        }
    }

    fn codes(steps: &[TestStep]) -> Vec<(&'static str, &'static str)> {
        steps.iter().map(|s| (s.step, s.message_code)).collect()
    }

    #[tokio::test]
    async fn without_a_driver_the_answer_is_driver_unavailable_and_nothing_else_is_tried() {
        let factory = Factory::new(vec![], Ok(()));
        let steps = run(
            factory.clone(),
            NodeEnvironment::Dev,
            "b1",
            &config("192.0.2.10"),
            BTreeMap::new(),
        )
        .await;
        assert_eq!(
            codes(&steps),
            [
                ("config", "ok"),
                ("driver", "driver_unavailable"),
                ("address", "skipped"),
                ("tls", "skipped"),
                ("connect", "skipped"),
                ("places", "skipped"),
            ]
        );
        assert!(steps.iter().all(|s| s.step == "config" || !s.ok));
        assert_eq!(steps[1].hint_code, "driver_unavailable");
        assert!(
            factory.saw_password.lock().is_none(),
            "no connection was attempted"
        );
    }

    #[tokio::test]
    async fn an_invalid_configuration_stops_the_test_at_the_first_step() {
        let mut bad = config("192.0.2.10");
        bad.name = "Not A Slug".to_string();
        let steps = run(
            Factory::new(vec![BridgeKind::Mqtt], Ok(())),
            NodeEnvironment::Dev,
            "b1",
            &bad,
            BTreeMap::new(),
        )
        .await;
        assert_eq!(steps[0].message_code, "config_invalid");
        assert!(steps[1..].iter().all(|s| s.message_code == "skipped"));
    }

    #[tokio::test]
    async fn every_step_passes_with_a_driver_and_the_connection_is_closed_again() {
        let factory = Factory::new(vec![BridgeKind::Mqtt], Ok(()));
        let mut secrets = BTreeMap::new();
        secrets.insert(
            "password".to_string(),
            BridgeSecret::new("hunter2".to_string()),
        );
        let steps = run(
            factory.clone(),
            NodeEnvironment::Dev,
            "b1",
            &config("192.0.2.10"),
            secrets,
        )
        .await;
        assert!(steps.iter().all(|s| s.ok), "{steps:?}");
        assert_eq!(steps[2].detail, "hosts=1 addresses=1");
        assert_eq!(steps[3].detail, "mode=off");
        assert_eq!(*factory.saw_password.lock(), Some(true));
        assert!(factory.closed.load(std::sync::atomic::Ordering::SeqCst));
        let shown = format!("{steps:?}");
        assert!(!shown.contains("hunter2"));
    }

    #[tokio::test]
    async fn a_refused_login_and_a_dead_server_are_told_apart() {
        let steps = run(
            Factory::new(vec![BridgeKind::Mqtt], Err(DriverError::auth("no"))),
            NodeEnvironment::Dev,
            "b1",
            &config("192.0.2.10"),
            BTreeMap::new(),
        )
        .await;
        let last = steps.iter().find(|s| s.step == "connect").unwrap();
        assert_eq!(
            (last.step, last.message_code, last.hint_code),
            ("connect", "auth_refused", "check_login")
        );
        // What the broker said is not passed on.
        assert!(last.detail.is_empty());

        let steps = run(
            Factory::new(
                vec![BridgeKind::Mqtt],
                Err(DriverError::transient("io", "refused by 10.0.0.1")),
            ),
            NodeEnvironment::Dev,
            "b1",
            &config("192.0.2.10"),
            BTreeMap::new(),
        )
        .await;
        let last = steps.iter().find(|s| s.step == "connect").unwrap();
        assert_eq!(last.message_code, "connect_failed");
        assert!(!format!("{last:?}").contains("10.0.0.1"));
    }

    #[tokio::test]
    async fn a_refused_setting_is_named_by_its_code_and_never_by_the_server_s_words() {
        let mut cfg = config("192.0.2.10");
        cfg.kind = BridgeKind::Amqp;
        let steps = run(
            Factory::new(
                vec![BridgeKind::Amqp],
                Err(DriverError::config(
                    "vhost_not_allowed",
                    "NOT_ALLOWED - vhost /x not found on 10.0.0.1",
                )),
            ),
            NodeEnvironment::Dev,
            "b1",
            &cfg,
            BTreeMap::new(),
        )
        .await;
        let last = steps.iter().find(|s| s.step == "connect").unwrap();
        assert_eq!(
            (last.message_code, last.hint_code, last.detail.as_str()),
            (
                "config_invalid",
                "fix_configuration",
                "code=vhost_not_allowed"
            )
        );
        assert!(!format!("{last:?}").contains("10.0.0.1"));
    }

    #[tokio::test]
    async fn only_mqtt_flags_a_failed_handshake_as_a_possible_missing_server_name() {
        let handshake = || Err(DriverError::config("tls_handshake", "no"));
        let mut details = Vec::new();
        for kind in [BridgeKind::Mqtt, BridgeKind::Amqp] {
            let mut cfg = config("192.0.2.10");
            cfg.kind = kind;
            let steps = run(
                Factory::new(vec![kind], handshake()),
                NodeEnvironment::Dev,
                "b1",
                &cfg,
                BTreeMap::new(),
            )
            .await;
            let last = steps.iter().find(|s| s.step == "connect").unwrap();
            assert_eq!(last.message_code, "tls_invalid");
            details.push(last.detail.clone());
        }
        assert_eq!(details, vec!["sni=none".to_string(), String::new()]);
    }

    #[tokio::test]
    async fn a_forbidden_address_stops_before_any_connection() {
        let factory = Factory::new(vec![BridgeKind::Mqtt], Ok(()));
        // The cloud metadata address is refused in every environment.
        let steps = run(
            factory.clone(),
            NodeEnvironment::Prod,
            "b1",
            &config("169.254.169.254"),
            BTreeMap::new(),
        )
        .await;
        let address = steps.iter().find(|s| s.step == "address").unwrap();
        assert_eq!(address.message_code, "address_not_allowed");
        assert!(factory.saw_password.lock().is_none());
    }

    #[tokio::test]
    async fn a_loopback_address_outside_dev_says_it_is_allowed_only_in_dev() {
        let factory = Factory::new(vec![BridgeKind::Mqtt], Ok(()));
        for host in ["127.0.0.1", "localhost"] {
            let steps = run(
                factory.clone(),
                NodeEnvironment::Prod,
                "b1",
                &config(host),
                BTreeMap::new(),
            )
            .await;
            let address = steps.iter().find(|s| s.step == "address").unwrap();
            assert_eq!(address.message_code, "address_not_allowed", "{host}");
            assert!(
                address.detail.contains("reason=loopback_dev_only"),
                "{host}: {}",
                address.detail
            );
        }
        // Another refusal keeps no such reason.
        let steps = run(
            factory,
            NodeEnvironment::Prod,
            "b1",
            &config("169.254.169.254"),
            BTreeMap::new(),
        )
        .await;
        let address = steps.iter().find(|s| s.step == "address").unwrap();
        assert!(!address.detail.contains("loopback"));
    }

    struct Hanging;

    #[async_trait]
    impl DriverFactory for Hanging {
        async fn connect(&self, _: &DriverSpec) -> Result<Arc<dyn BridgeDriver>, DriverError> {
            std::future::pending().await
        }
        fn kinds(&self) -> Vec<BridgeKind> {
            vec![BridgeKind::Mqtt]
        }
    }

    #[tokio::test]
    async fn the_whole_test_has_one_deadline_shorter_than_its_steps_would_allow() {
        let started = Instant::now();
        let steps = run_within(
            Arc::new(Hanging),
            NodeEnvironment::Dev,
            "b1",
            &config("192.0.2.10"),
            BTreeMap::new(),
            Duration::from_secs(60),
            Duration::from_millis(100),
        )
        .await;
        assert!(started.elapsed() < Duration::from_secs(5));
        let last = steps.iter().find(|s| s.step == "connect").unwrap();
        assert_eq!(
            (last.step, last.message_code),
            ("connect", "connect_failed")
        );
        assert_eq!(last.detail, "timeout=1");
        assert_eq!(codes(&steps).last(), Some(&("places", "skipped")));
    }

    #[test]
    fn a_tls_section_and_a_mapping_that_do_not_parse_are_found_before_connecting() {
        let mut bad_tls = config("192.0.2.10");
        bad_tls.tls = json!({"mode": "sideways"}).as_object().unwrap().clone();
        assert_eq!(check_semantics(&bad_tls), Err(ConfigFault::Tls));
        assert_eq!(ConfigFault::Tls.code(), "bus.bridge_tls_invalid");

        let mut bad_mapping = config("192.0.2.10");
        bad_mapping
            .routes
            .push(crate::bus::bridge::model::BridgeRoute {
                route_id: uuid::Uuid::new_v4().to_string(),
                direction: crate::bus::bridge::model::RouteDirection::Out,
                topic: "orders".to_string(),
                enabled: true,
                external: serde_json::Value::Null,
                mapping: json!("not an object"),
                loop_guard: serde_json::Value::Null,
                on_reject: serde_json::Value::Null,
                created_at_ms: None,
            });
        assert_eq!(check_semantics(&bad_mapping), Err(ConfigFault::Mapping));
        assert_eq!(ConfigFault::Mapping.code(), "bus.bridge_mapping_invalid");
        assert_eq!(check_semantics(&config("192.0.2.10")), Ok(()));
    }

    #[tokio::test]
    async fn the_config_step_reports_which_section_does_not_parse() {
        let mut bad = config("192.0.2.10");
        bad.tls = json!({"mode": "sideways"}).as_object().unwrap().clone();
        let steps = run(
            Factory::new(vec![BridgeKind::Mqtt], Ok(())),
            NodeEnvironment::Dev,
            "b1",
            &bad,
            BTreeMap::new(),
        )
        .await;
        assert_eq!(
            (steps[0].message_code, steps[0].detail.as_str()),
            ("config_invalid", "section=tls")
        );
        assert!(steps[1..].iter().all(|s| s.message_code == "skipped"));
    }

    async fn places_of(probed: Probed) -> TestStep {
        let factory = Factory::probing(vec![BridgeKind::Amqp], Ok(()), probed);
        let mut cfg = config("192.0.2.10");
        cfg.kind = BridgeKind::Amqp;
        let steps = run(
            factory.clone(),
            NodeEnvironment::Dev,
            "b1",
            &cfg,
            BTreeMap::new(),
        )
        .await;
        assert_eq!(steps.len(), 6, "{steps:?}");
        assert!(factory.closed.load(std::sync::atomic::Ordering::SeqCst));
        steps.into_iter().last().unwrap()
    }

    fn missing(code: &str) -> DriverError {
        DriverError::config(code, "the broker said 10.0.0.1")
    }

    #[tokio::test]
    async fn a_driver_with_no_places_to_check_passes_the_places_step_with_none() {
        let step = places_of(Vec::new()).await;
        assert_eq!(
            (step.step, step.ok, step.detail.as_str()),
            ("places", true, "none")
        );
    }

    #[tokio::test]
    async fn places_that_all_exist_pass_and_a_queue_to_create_says_so() {
        let step = places_of(vec![
            ("r1".into(), Ok(PlaceState::Exists)),
            ("r2".into(), Ok(PlaceState::Exists)),
        ])
        .await;
        assert_eq!((step.ok, step.detail.as_str()), (true, "places=2"));
        let step = places_of(vec![
            ("r1".into(), Ok(PlaceState::Exists)),
            ("r2".into(), Ok(PlaceState::WillCreate)),
        ])
        .await;
        assert_eq!((step.ok, step.detail.as_str()), (true, "create"));
    }

    #[tokio::test]
    async fn a_missing_or_refused_place_names_its_route_and_the_first_failure_wins() {
        for code in ["exchange_not_found", "queue_not_found"] {
            let step = places_of(vec![
                ("r1".into(), Ok(PlaceState::Exists)),
                ("r2".into(), Err(missing(code))),
                ("r3".into(), Err(missing("topic_not_authorized"))),
            ])
            .await;
            assert_eq!(
                (
                    step.ok,
                    step.message_code,
                    step.hint_code,
                    step.detail.as_str()
                ),
                (false, "place_missing", "check_places", "route=r2"),
                "{code}"
            );
            assert!(!format!("{step:?}").contains("10.0.0.1"));
        }
        let step = places_of(vec![("r9".into(), Err(missing("topic_not_authorized")))]).await;
        assert_eq!(
            (step.message_code, step.hint_code, step.detail.as_str()),
            ("place_refused", "check_rights", "route=r9")
        );
        let step = places_of(vec![("r1".into(), Err(missing("queue_locked")))]).await;
        assert_eq!(
            (step.message_code, step.hint_code, step.detail.as_str()),
            ("queue_locked", "check_places", "route=r1")
        );
        let step = places_of(vec![("r1".into(), Err(missing("closed")))]).await;
        assert_eq!(step.message_code, "connect_failed");
    }

    #[test]
    fn only_enabled_routes_are_probed_and_a_destination_expression_drops_the_static_key() {
        let route = |id: &str, enabled: bool, direction, external, mapping| {
            crate::bus::bridge::model::BridgeRoute {
                route_id: id.to_string(),
                direction,
                topic: "t".to_string(),
                enabled,
                external,
                mapping,
                loop_guard: serde_json::Value::Null,
                on_reject: serde_json::Value::Null,
                created_at_ms: None,
            }
        };
        let mut cfg = config("192.0.2.10");
        cfg.routes = vec![
            route(
                "off",
                false,
                RouteDirection::Out,
                json!({"exchange": "gone"}),
                json!({}),
            ),
            route(
                "plain",
                true,
                RouteDirection::Out,
                json!({"routing_key": "q1"}),
                json!({}),
            ),
            route(
                "dest",
                true,
                RouteDirection::Out,
                json!({"routing_key": "q2", "exchange": "ex"}),
                json!({"destination": {"cel": "'q3'"}}),
            ),
            route(
                "in",
                true,
                RouteDirection::In,
                json!({"queue": "q4"}),
                json!({"destination": {"cel": "'x'"}}),
            ),
        ];
        let probed = probe_routes(&cfg);
        let seen: Vec<(&str, &serde_json::Value)> = probed
            .iter()
            .map(|r| (r.route_id.as_str(), &r.external))
            .collect();
        assert_eq!(
            seen,
            vec![
                ("plain", &json!({"routing_key": "q1"})),
                ("dest", &json!({"exchange": "ex"})),
                ("in", &json!({"queue": "q4"})),
            ]
        );
    }
}
