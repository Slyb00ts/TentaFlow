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
        #[cfg(not(any(target_os = "ios", target_os = "android")))]
        super::model::BridgeKind::Mllp => {
            super::mllp::validate_config(config).map_err(|e| ConfigFault::Driver {
                field: e.field,
                code: e.code,
                message: e.message,
            })
        }
        super::model::BridgeKind::MessageLog => {
            super::journal::validate_config(config).map_err(|e| ConfigFault::Driver {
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
/// A PostgreSQL journal: whether tables of its schema hold names the traffic
/// statistics need (`BridgeDriver::names_taken`). A collision is no failure of
/// the bridge: the step passes and says it (`names_taken`).
pub const STEP_NAMES: &str = "names";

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

    // A journal in a local file has no host to resolve and no TLS to build.
    let (resolved, built) = if super::supervisor::journal_is_local(config) {
        let started = Instant::now();
        steps.push(TestStep::ok(STEP_ADDRESS, started, "local=1".to_string()));
        steps.push(TestStep::ok(STEP_TLS, started, "mode=off".to_string()));
        (Vec::new(), tls::OwnSide::default())
    } else {
        let started = Instant::now();
        let hosts = match parse_hosts(&config.endpoint) {
            // Its own address: there is nothing to look up.
            Ok(_) if config.listens() => Vec::new(),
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
        let facts = if config.listens() {
            "listen=1".to_string()
        } else {
            format!("hosts={} addresses={address_count}", hosts.len())
        };
        steps.push(TestStep::ok(STEP_ADDRESS, started, facts));

        let started = Instant::now();
        // Reading the system trust store can take a while: not on a worker.
        let tls_json = config.tls.clone();
        let client_key = secrets
            .get("client_key_pem")
            .map(|key| BridgeSecret::new(key.expose().to_string()));
        let listens = config.listens();
        let built = tokio::task::spawn_blocking(move || {
            TlsSettings::from_json(&tls_json)
                .and_then(|settings| tls::OwnSide::build(&settings, client_key.as_ref(), listens))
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
        let detail = if built.is_off() {
            "mode=off".to_string()
        } else {
            built
                .earliest_not_after_ms()
                .map_or_else(String::new, |ms| format!("not_after_ms={ms}"))
        };
        steps.push(TestStep::ok(STEP_TLS, started, detail));
        (resolved, built)
    };

    let started = Instant::now();
    let spec = DriverSpec {
        kind: config.kind,
        instance_id: String::new(),
        bridge_id: bridge_id.to_string(),
        endpoint: config.endpoint.clone(),
        auth: config.auth.clone(),
        limits: config.limits.clone().unwrap_or_default(),
        tls: built.client,
        server_tls: built.server,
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
                    let mut facts = Vec::new();
                    if count > 0 {
                        facts.push(format!("brokers={count}"));
                    }
                    // A connection with no login was not "logged in": the screen words it so.
                    let no_login = config
                        .auth
                        .get("mechanism")
                        .and_then(|m| m.as_str())
                        .map_or(true, |m| m == "none");
                    if no_login {
                        facts.push("login=none".to_string());
                    }
                    let detail = facts.join(" ");
                    steps.push(TestStep::ok(STEP_CONNECT, started, detail));
                    let started = Instant::now();
                    let routes = probe_routes(config);
                    let probed = tokio::time::timeout(budget(), driver.probe(&routes)).await;
                    steps.push(places_step(probed, started));
                    let started = Instant::now();
                    let taken = tokio::time::timeout(budget(), driver.names_taken()).await;
                    driver.close().await;
                    steps.extend(names_step(taken, config, started));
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
    // A port of this computer that cannot be opened: what is wrong is here, not there.
    if matches!(
        e.code.as_str(),
        "port_in_use" | "address_not_here" | "port_not_allowed" | "port_not_opened"
    ) {
        let detail = format!("code={}", e.code);
        return TestStep::failed(
            STEP_CONNECT,
            started,
            "port_not_opened",
            "check_port",
            detail,
        );
    }
    let (code, hint) = match (e.class, e.code.as_str()) {
        (_, "tls_certificate" | "tls_handshake") => ("tls_invalid", "check_certificates"),
        (ErrorClass::Auth, _) => ("auth_refused", "check_login"),
        (ErrorClass::Config, _) => ("config_invalid", "fix_configuration"),
        (ErrorClass::Unsupported, _) => ("driver_unavailable", "driver_unavailable"),
        (ErrorClass::Transient, _) => ("connect_failed", "check_server"),
    };
    let mut detail = Vec::new();
    // An MLLP bridge has one address, and it is the one on the screen.
    if let Some(endpoint) = endpoint.filter(|_| kind != BridgeKind::Mllp) {
        detail.push(format!("broker={endpoint}"));
    }
    // The handshake goes to an address: no server name is sent. A failure that
    // may be that is flagged so the screen can say so. AMQP and Kafka send the
    // name, so only MQTT can be missing it.
    if e.code == "tls_handshake" && kind == BridgeKind::Mqtt {
        detail.push("sni=none".to_string());
    } else if matches!(e.code.as_str(), "protocol" | "hung_up") {
        // An answer the bridge cannot read: usually the port of another
        // listener (login or TLS expected, or not). Or a door shut at once: the
        // other side does not know this node.
        detail.push(format!("code={}", e.code));
    } else if e.class == ErrorClass::Config && !e.code.starts_with("tls_") {
        // A refused setting is named by its fixed code (a virtual host the
        // login cannot open, an address the rules refuse), never by what the
        // server said.
        detail.push(format!("code={}", e.code));
    }
    TestStep::failed(STEP_CONNECT, started, code, hint, detail.join(" "))
}

/// The `names` step from what the driver found (`None`: the driver has no
/// place the statistics could share). The first name taken is said with its
/// schema; a read that failed or took too long passes with `unknown`: the
/// bridge itself works, and the statistics say it again when they start.
fn names_step(
    taken: Result<Option<Result<Vec<String>, DriverError>>, tokio::time::error::Elapsed>,
    config: &BridgeConfig,
    started: Instant,
) -> Option<TestStep> {
    let schema = super::journal::JournalSettings::parse(&config.endpoint, &config.auth)
        .ok()
        .and_then(|settings| settings.postgres)
        .map(|pg| pg.schema)
        .unwrap_or_default();
    Some(match taken {
        Ok(None) => return None,
        Ok(Some(Ok(names))) => match names.first() {
            None => TestStep::ok(STEP_NAMES, started, String::new()),
            Some(table) => TestStep {
                message_code: "names_taken",
                ..TestStep::ok(
                    STEP_NAMES,
                    started,
                    format!("schema={schema} table={table} count={}", names.len()),
                )
            },
        },
        Ok(Some(Err(_))) | Err(_) => TestStep::ok(STEP_NAMES, started, "unknown".to_string()),
    })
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

/// The `places` step from what the driver's `probe` found. The first place
/// that cannot be used names the failure (`route=<id>`); every one that cannot
/// is listed as a `place=<route>:<code>:<topic>:<a>:<b>` fact (`-` for what
/// the place does not have), and `ok=<n>` counts the answers that were fine,
/// so the screen shows each topic on its own. A driver with no places to
/// check (MQTT) answers with an empty list: ok, detail `none`.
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
    let mut fine = 0usize;
    let mut first: Option<(&'static str, &'static str, &str)> = None;
    let mut places = Vec::new();
    for (route_id, state) in &found {
        match state {
            Ok(PlaceState::Exists) => fine += 1,
            Ok(PlaceState::WillCreate) => {
                will_create = true;
                fine += 1;
            }
            Ok(PlaceState::ExistsRightsUnverified) => {
                unverified = true;
                fine += 1;
            }
            Err(e) => {
                let (code, hint) = match e.code.as_str() {
                    "exchange_not_found"
                    | "queue_not_found"
                    | "topic_not_found"
                    | "partition_not_found"
                    | "table_missing" => ("place_missing", "check_places"),
                    "topic_not_authorized" | "permission_denied" => {
                        ("place_refused", "check_rights")
                    }
                    // A journal whose login may write but not keep the
                    // partitions (and so the retention) of its table.
                    "maintenance_permission_denied" => {
                        ("place_maintenance_refused", "check_rights")
                    }
                    "queue_locked" => ("queue_locked", "check_places"),
                    "route_invalid" | "config_invalid" | "too_many_partitions" => {
                        ("config_invalid", "fix_configuration")
                    }
                    _ => ("connect_failed", "check_server"),
                };
                first.get_or_insert((code, hint, route_id));
                if let Some(place) = place_fact(route_id, e) {
                    places.push(place);
                }
            }
        }
    }
    if let Some((code, hint, route_id)) = first {
        let mut detail = format!("route={route_id} ok={fine}");
        for place in places {
            detail.push_str(" place=");
            detail.push_str(&place);
        }
        return TestStep::failed(STEP_PLACES, started, code, hint, detail);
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

/// `<route>:<code>:<topic>:<a>:<b>` for a place the screen can name: the
/// topic and the two numbers a driver put in the error as `topic=`,
/// `partition=`/`partitions=` and `partitions=`/`max=` (a partition that does
/// not exist: the one asked for and how many there are; too many partitions:
/// how many and the most allowed). Only plain words and numbers pass, never a
/// server's text. `None` for a failure that is no place problem (a request
/// that got no answer).
fn place_fact(route_id: &str, e: &DriverError) -> Option<String> {
    const KNOWN: [&str; 9] = [
        "exchange_not_found",
        "queue_not_found",
        "topic_not_found",
        "partition_not_found",
        "topic_not_authorized",
        "queue_locked",
        "route_invalid",
        "config_invalid",
        "too_many_partitions",
    ];
    if !KNOWN.contains(&e.code.as_str()) {
        return None;
    }
    let plain = |value: &str| {
        !value.is_empty()
            && value.len() <= 249
            && value
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
    };
    let fact = |key: &str| {
        e.message
            .split_whitespace()
            .find_map(|part| part.strip_prefix(key)?.strip_prefix('='))
            .filter(|value| plain(value))
    };
    let (a, b) = match e.code.as_str() {
        "partition_not_found" => (fact("partition"), fact("partitions")),
        "too_many_partitions" => (fact("partitions"), fact("max")),
        _ => (None, None),
    };
    Some(format!(
        "{route_id}:{}:{}:{}:{}",
        e.code,
        fact("topic").unwrap_or("-"),
        a.unwrap_or("-"),
        b.unwrap_or("-")
    ))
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
    #[test]
    fn the_places_step_lists_every_bad_place_and_counts_the_good_ones() {
        let found: Probed = vec![
            (
                "r1".to_string(),
                Err(DriverError::config(
                    "topic_not_found",
                    "topic=finanse.faktury",
                )),
            ),
            ("r2".to_string(), Ok(PlaceState::Exists)),
            (
                "r3".to_string(),
                Err(DriverError::config(
                    "partition_not_found",
                    "topic=his.zlecenia partition=9 partitions=6",
                )),
            ),
        ];
        let step = places_step(Ok(found), Instant::now());
        assert!(!step.ok);
        assert_eq!(step.message_code, "place_missing");
        assert_eq!(
            step.detail,
            "route=r1 ok=1 place=r1:topic_not_found:finanse.faktury:-:- \
             place=r3:partition_not_found:his.zlecenia:9:6"
        );
    }
}
