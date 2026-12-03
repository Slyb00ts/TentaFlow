// =============================================================================
// File: tests/bridges/common.rs - shared harness of the bridge gates
// =============================================================================
// Included with `#[path = "bridges/common.rs"] mod common;` by
// `tests/bus_bridge_mqtt.rs`, `tests/bus_bridge_mqtt_chaos.rs` and
// `benches/bus_bridge_perf.rs` (SUM/tentabus/PLAN-M5-MOSTKI.md section 7).
//
// What it gives them:
//   * the broker addresses from the environment (`brokers`), the helpers that
//     restart a broker and drive toxiproxy;
//   * `Rig`: a REAL TentaBus engine (`BusService` over the real migrations),
//     bridges created through `bus::bridge::store`, and the REAL supervisor
//     with the REAL MQTT driver (no mock anywhere);
//   * raw MQTT clients (`Tap`, `feed`) that look at the wire from outside the
//     bridge, so what a test asserts is what a foreign client sees;
//   * payload helpers that make a message id out of (partition, sequence).
//
// Adding AMQP or Kafka later: add their `Brokers` fields next to the MQTT ones,
// a `DriverFactory` that routes by kind in `bus::bridge::register_drivers`, and
// a `BridgeDef::<kind>` constructor here; the rest (`Rig`, payloads, readers,
// chaos helpers) does not name a protocol.
// =============================================================================
#![allow(dead_code, clippy::too_many_arguments)]

use std::collections::BTreeMap;
use std::net::ToSocketAddrs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use bytes::Bytes;
use parking_lot::Mutex;
use serde_json::{json, Map, Value};

use tentaflow_core::auth::actor::ActorKind;
use tentaflow_core::bus::bridge::backoff::SystemClock;
use tentaflow_core::bus::bridge::model::{
    BridgeConfig, BridgeKind, BridgeRoute, BridgeSecret, RouteDirection,
};
use tentaflow_core::bus::bridge::mqtt::MqttDriverFactory;
use tentaflow_core::bus::bridge::status::{BridgeSnapshot, BridgeState};
use tentaflow_core::bus::bridge::store::{self, Actor};
use tentaflow_core::bus::bridge::supervisor::{BridgeSupervisor, SupervisorConfig};
use tentaflow_core::bus::instance::BusInstanceId;
use tentaflow_core::bus::topics::TopicOptions;
use tentaflow_core::bus::{
    BusAction, BusAuthorizer, BusCallContext, BusInitConfig, BusService, BusServiceError,
    PublishBatch, PublishRecord, DEFAULT_PUBLISH_ACK_TIMEOUT,
};
use tentaflow_core::crypto::SettingsCipher;
use tentaflow_core::db::DbPool;
use tentaflow_protocol::environment::NodeEnvironment;

pub const ORG: &str = "org-default";

// ---------------------------------------------------------------------------
// Where the brokers are
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct Addr {
    pub host: String,
    pub port: u16,
}

impl Addr {
    pub fn parse(url: &str) -> Addr {
        let rest = url.split("://").last().unwrap_or(url);
        let rest = rest.trim_end_matches('/');
        let (host, port) = rest
            .rsplit_once(':')
            .unwrap_or_else(|| panic!("broker address '{url}' has no port"));
        Addr {
            host: host.to_string(),
            port: port
                .parse()
                .unwrap_or_else(|_| panic!("broker address '{url}' has a bad port")),
        }
    }

    pub fn hostport(&self) -> String {
        format!("{}:{}", self.host, self.port)
    }
}

/// What `scripts/bus-bridge-gates.sh` exports (see `tests/bridges/docker-compose.yml`).
#[derive(Debug, Clone)]
pub struct Brokers {
    pub plain: Addr,
    pub user: String,
    pub pass: String,
    pub tls: Option<Addr>,
    pub mtls: Option<Addr>,
    pub expired: Option<Addr>,
    pub othername: Option<Addr>,
    /// The plain listener behind toxiproxy.
    pub proxy: Option<Addr>,
    pub toxiproxy_api: Option<String>,
    /// Docker container of the mosquitto behind every listener above.
    pub container: Option<String>,
    pub cert_dir: Option<PathBuf>,
}

fn var(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|v| !v.trim().is_empty())
}

pub fn brokers() -> Brokers {
    let plain = var("TENTAFLOW_BRIDGE_TEST_MQTT_URL").unwrap_or_else(|| {
        panic!(
            "TENTAFLOW_BRIDGE_TEST_MQTT_URL is not set; run these tests through \
             scripts/bus-bridge-gates.sh (it starts tests/bridges/docker-compose.yml)"
        )
    });
    let addr = |name: &str| var(name).map(|u| Addr::parse(&u));
    Brokers {
        plain: Addr::parse(&plain),
        user: var("TENTAFLOW_BRIDGE_TEST_MQTT_USER").unwrap_or_else(|| "tf".into()),
        pass: var("TENTAFLOW_BRIDGE_TEST_MQTT_PASS").unwrap_or_else(|| "tfpass".into()),
        tls: addr("TENTAFLOW_BRIDGE_TEST_MQTT_TLS_URL"),
        mtls: addr("TENTAFLOW_BRIDGE_TEST_MQTT_MTLS_URL"),
        expired: addr("TENTAFLOW_BRIDGE_TEST_MQTT_EXPIRED_URL"),
        othername: addr("TENTAFLOW_BRIDGE_TEST_MQTT_OTHERNAME_URL"),
        proxy: addr("TENTAFLOW_BRIDGE_TEST_MQTT_PROXY_URL"),
        toxiproxy_api: var("TENTAFLOW_BRIDGE_TEST_TOXIPROXY_API"),
        container: var("TENTAFLOW_BRIDGE_TEST_MQTT_CONTAINER"),
        cert_dir: var("TENTAFLOW_BRIDGE_TEST_CERT_DIR").map(PathBuf::from),
    }
}

impl Brokers {
    pub fn need<'a>(what: &str, value: &'a Option<Addr>) -> &'a Addr {
        value
            .as_ref()
            .unwrap_or_else(|| panic!("the {what} listener is not configured in the environment"))
    }

    pub fn cert(&self, file: &str) -> String {
        let dir = self
            .cert_dir
            .as_ref()
            .expect("TENTAFLOW_BRIDGE_TEST_CERT_DIR is not set");
        std::fs::read_to_string(dir.join(file))
            .unwrap_or_else(|e| panic!("certificate file {file}: {e}"))
    }

    pub fn container(&self) -> &str {
        self.container
            .as_deref()
            .expect("TENTAFLOW_BRIDGE_TEST_MQTT_CONTAINER is not set")
    }

    /// `docker restart` of the broker, then waits until it takes connections.
    /// Returns how long the broker was away.
    pub fn restart(&self) -> Duration {
        let started = Instant::now();
        docker(&["restart", self.container()]);
        wait_listening(&self.plain, Duration::from_secs(60));
        started.elapsed()
    }
}

impl Brokers {
    /// Logins the broker refused since `since_unix` (seconds), counted from its
    /// own log: the one witness of how often the bridge really tried.
    pub fn refused_logins_since(&self, since_unix: u64) -> usize {
        let container = self.container.as_deref().expect("a broker container");
        let out = Command::new("docker")
            .args(["logs", "--since", &since_unix.to_string(), container])
            .output()
            .expect("docker logs");
        let text = format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        text.lines()
            .filter(|l| l.contains("not authorised"))
            .count()
    }
}

pub fn docker(args: &[&str]) -> String {
    let out = Command::new("docker")
        .args(args)
        .output()
        .unwrap_or_else(|e| panic!("docker {args:?}: {e}"));
    assert!(
        out.status.success(),
        "docker {args:?} failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).into_owned()
}

/// Blocks until `addr` accepts a TCP connection.
pub fn wait_listening(addr: &Addr, within: Duration) {
    let deadline = Instant::now() + within;
    loop {
        let reachable = addr
            .hostport()
            .to_socket_addrs()
            .ok()
            .and_then(|mut a| a.next())
            .is_some_and(|sa| {
                std::net::TcpStream::connect_timeout(&sa, Duration::from_secs(1)).is_ok()
            });
        if reachable {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "{} never came back",
            addr.hostport()
        );
        std::thread::sleep(Duration::from_millis(100));
    }
}

// ---------------------------------------------------------------------------
// toxiproxy
// ---------------------------------------------------------------------------

pub struct Toxiproxy {
    api: String,
    http: reqwest::Client,
}

impl Toxiproxy {
    pub fn new(b: &Brokers) -> Self {
        Self {
            api: b
                .toxiproxy_api
                .clone()
                .expect("TENTAFLOW_BRIDGE_TEST_TOXIPROXY_API is not set"),
            http: reqwest::Client::new(),
        }
    }

    /// `kind`: latency, bandwidth, slow_close, timeout, reset_peer, slicer,
    /// limit_data. `toxicity` is the share of connections the toxic applies to.
    pub async fn add(&self, name: &str, kind: &str, stream: &str, toxicity: f32, attrs: Value) {
        let body = json!({
            "name": name, "type": kind, "stream": stream,
            "toxicity": toxicity, "attributes": attrs,
        });
        let res = self
            .http
            .post(format!("{}/proxies/mqtt/toxics", self.api))
            .json(&body)
            .send()
            .await
            .expect("toxiproxy answers");
        assert!(
            res.status().is_success(),
            "toxic {name}: {}",
            res.text().await.unwrap_or_default()
        );
    }

    pub async fn remove(&self, name: &str) {
        let _ = self
            .http
            .delete(format!("{}/proxies/mqtt/toxics/{name}", self.api))
            .send()
            .await;
    }

    pub async fn clear(&self) {
        let list = self
            .http
            .get(format!("{}/proxies/mqtt/toxics", self.api))
            .send()
            .await
            .expect("toxiproxy answers")
            .json::<Value>()
            .await
            .unwrap_or(Value::Null);
        for toxic in list.as_array().cloned().unwrap_or_default() {
            if let Some(name) = toxic.get("name").and_then(Value::as_str) {
                self.remove(name).await;
            }
        }
        self.enable(true).await;
    }

    /// Disabling the proxy drops every connection and refuses new ones.
    pub async fn enable(&self, enabled: bool) {
        let res = self
            .http
            .post(format!("{}/proxies/mqtt", self.api))
            .json(&json!({"enabled": enabled}))
            .send()
            .await
            .expect("toxiproxy answers");
        assert!(res.status().is_success());
    }
}

// ---------------------------------------------------------------------------
// Waiting
// ---------------------------------------------------------------------------

pub async fn wait_until(within: Duration, mut check: impl FnMut() -> bool) -> bool {
    let deadline = tokio::time::Instant::now() + within;
    loop {
        if check() {
            return true;
        }
        if tokio::time::Instant::now() >= deadline {
            return false;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// Runs a blocking engine call from a test body on an async worker.
pub fn sync<R>(f: impl FnOnce() -> R) -> R {
    if tokio::runtime::Handle::try_current().is_ok() {
        tokio::task::block_in_place(f)
    } else {
        f()
    }
}

pub fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// Resident set of this process in KiB (Linux; 0 elsewhere).
pub fn rss_kib() -> u64 {
    std::fs::read_to_string("/proc/self/statm")
        .ok()
        .and_then(|s| s.split_whitespace().nth(1)?.parse::<u64>().ok())
        .map(|pages| pages * 4)
        .unwrap_or(0)
}

// ---------------------------------------------------------------------------
// Messages: an id is (partition, sequence)
// ---------------------------------------------------------------------------

/// `PP:SSSSSSSSSS:xxxx...` padded to `size` bytes.
pub fn payload(partition: u32, seq: u64, size: usize) -> Bytes {
    let mut text = format!("{partition:02}:{seq:010}:");
    while text.len() < size {
        text.push('x');
    }
    Bytes::from(text)
}

pub fn parse_id(payload: &[u8]) -> Option<(u32, u64)> {
    let text = std::str::from_utf8(payload.get(..13)?).ok()?;
    let (p, rest) = text.split_once(':')?;
    let seq = rest.trim_end_matches(':').parse().ok()?;
    Some((p.parse().ok()?, seq))
}

/// What a set of messages looked like to a receiver.
#[derive(Debug, Default, Clone)]
pub struct Quality {
    pub total: usize,
    pub unique: usize,
    pub duplicates: usize,
    pub lost: Vec<(u32, u64)>,
    /// Number of times the first-seen order of a partition went backwards.
    pub order_violations: usize,
    /// The first few: (partition, id seen first, the smaller id that came next).
    pub order_examples: Vec<(u32, u64, u64)>,
}

/// `expected`: how many sequences `0..expected` each of `partitions` should
/// have arrived. `seen` is in arrival order.
pub fn quality(seen: &[(u32, u64)], partitions: u32, expected: u64) -> Quality {
    let mut firsts: BTreeMap<u32, Vec<u64>> = BTreeMap::new();
    let mut have: std::collections::HashSet<(u32, u64)> = std::collections::HashSet::new();
    for id in seen {
        if have.insert(*id) {
            firsts.entry(id.0).or_default().push(id.1);
        }
    }
    let mut q = Quality {
        total: seen.len(),
        unique: have.len(),
        duplicates: seen.len() - have.len(),
        ..Default::default()
    };
    for p in 0..partitions {
        for s in 0..expected {
            if !have.contains(&(p, s)) {
                q.lost.push((p, s));
            }
        }
    }
    for (partition, list) in &firsts {
        for w in list.windows(2).filter(|w| w[1] < w[0]) {
            q.order_violations += 1;
            if q.order_examples.len() < 5 {
                q.order_examples.push((*partition, w[0], w[1]));
            }
        }
    }
    q
}

// ---------------------------------------------------------------------------
// The engine
// ---------------------------------------------------------------------------

struct AllowAll;

impl BusAuthorizer for AllowAll {
    fn authorize(&self, _: &BusCallContext, _: BusAction, _: &str) -> Result<(), BusServiceError> {
        Ok(())
    }
    fn authorize_group(
        &self,
        _: &BusCallContext,
        _: BusAction,
        _: &str,
        _: &str,
    ) -> Result<(), BusServiceError> {
        Ok(())
    }
    fn generation(&self) -> u64 {
        0
    }
}

pub fn new_instance_id() -> String {
    format!("tentabus-{:08x}", rand_u32())
}

fn rand_u32() -> u32 {
    let u = uuid::Uuid::new_v4();
    let b = u.as_bytes();
    u32::from_le_bytes([b[0], b[1], b[2], b[3]])
}

pub struct Rig {
    pub svc: Arc<BusService>,
    pub db: DbPool,
    pub instance: String,
    pub org: String,
    pub cipher: Arc<SettingsCipher>,
    pub dir: PathBuf,
    _tmp: Option<tempfile::TempDir>,
}

#[derive(Default)]
pub struct RigOptions {
    /// Keep the databases and logs here (a node that is killed and started
    /// again); a temp dir and in-memory databases when `None`.
    pub dir: Option<PathBuf>,
    /// The instance id to use; a fresh one when `None`.
    pub instance: Option<String>,
    pub retention_sweep: Option<Duration>,
}

pub const CIPHER_KEY: [u8; 32] = [7u8; 32];

impl Rig {
    pub fn new() -> Rig {
        Rig::with(RigOptions::default())
    }

    pub fn with(options: RigOptions) -> Rig {
        let instance = options.instance.unwrap_or_else(new_instance_id);
        let (tmp, dir) = match options.dir {
            Some(dir) => {
                std::fs::create_dir_all(&dir).expect("rig dir");
                (None, dir)
            }
            None => {
                let tmp = tempfile::tempdir().expect("temp dir");
                let dir = tmp.path().to_path_buf();
                (Some(tmp), dir)
            }
        };
        let persistent = tmp.is_none();
        let db = if persistent {
            tentaflow_core::db::init(&dir.join("tentaflow.db")).expect("platform db")
        } else {
            tentaflow_core::db::init(Path::new(":memory:")).expect("platform db")
        };
        // Loopback brokers are refused outside a Dev environment.
        tentaflow_core::services::environment::set_node_environment(&db, NodeEnvironment::Dev)
            .expect("environment");
        let local = {
            let conn = if persistent {
                rusqlite::Connection::open(dir.join("tentabus.db")).expect("local db")
            } else {
                rusqlite::Connection::open_in_memory().expect("local db")
            };
            tentaflow_core::bus::db::migrate(&conn).expect("migrate local db");
            Arc::new(tentaflow_core::db::Db::from_connection(conn))
        };
        let cipher = Arc::new(SettingsCipher::new(&CIPHER_KEY));
        let svc = Arc::new(
            BusService::new(BusInitConfig {
                instance_id: BusInstanceId::parse(&instance).expect("instance id"),
                bus_dir: dir.join("bus"),
                db: db.clone(),
                local_db: local,
                authorizer: Arc::new(AllowAll),
                retention_interval: options.retention_sweep,
                dedup_expected_rate_per_sec: 10_000,
                partition_handle_lru: None,
                publish_ack_timeout: DEFAULT_PUBLISH_ACK_TIMEOUT,
                settings_cipher: Some(cipher.clone()),
            })
            .expect("bus service"),
        );
        Rig {
            svc,
            db,
            instance,
            org: ORG.to_string(),
            cipher,
            dir,
            _tmp: tmp,
        }
    }

    /// A rig over an engine somebody else built (a node of the 3-node
    /// cluster). The cipher key is the one every test engine uses.
    pub fn from_parts(svc: Arc<BusService>, db: DbPool, instance: &str, org: &str) -> Rig {
        Rig {
            svc,
            db,
            instance: instance.to_string(),
            org: org.to_string(),
            cipher: Arc::new(SettingsCipher::new(&CIPHER_KEY)),
            dir: PathBuf::new(),
            _tmp: None,
        }
    }

    pub fn admin(&self) -> BusCallContext {
        BusCallContext {
            instance_id: BusInstanceId::parse(&self.instance).unwrap(),
            org_id: self.org.clone(),
            actor: Some("tester".to_string()),
            actor_kind: ActorKind::User,
            correlation_id: Some("corr-gate".to_string()),
            origin: "test".to_string(),
        }
    }

    pub fn topic(&self, name: &str, partitions: u32) {
        self.topic_with(
            name,
            TopicOptions {
                partitions: Some(partitions),
                max_delivery_attempts: Some(2),
                retry_backoff_ms: Some(100),
                ..Default::default()
            },
        );
    }

    pub fn topic_with(&self, name: &str, options: TopicOptions) {
        sync(|| self.svc.create_topic(&self.admin(), name, options)).expect("topic");
    }

    /// Appends `range` of sequences to `topic`, as `size` byte messages, to
    /// `partition` (or spread by key). Returns after the engine accepted all.
    pub fn publish_seq(
        &self,
        topic: &str,
        partition: u32,
        range: std::ops::Range<u64>,
        size: usize,
        headers: &[(&str, &str)],
        keyed: bool,
    ) {
        let mut next = range.start;
        while next < range.end {
            let end = (next + 500).min(range.end);
            let records: Vec<PublishRecord> = (next..end)
                .map(|seq| PublishRecord {
                    key: keyed.then(|| Bytes::from(format!("key-{partition}-{seq}"))),
                    headers: headers
                        .iter()
                        .map(|(k, v)| (k.to_string(), Bytes::from(v.to_string())))
                        .collect(),
                    payload: payload(partition, seq, size),
                    timestamp_ms: now_ms(),
                    schema_id: 0,
                })
                .collect();
            // The bus meters publishers: a fast machine hits the quota and is
            // told when to come back.
            loop {
                let result = sync(|| {
                    self.svc.publish(
                        &self.admin(),
                        topic,
                        PublishBatch {
                            partition: Some(partition),
                            producer: None,
                            records: records.clone(),
                        },
                    )
                });
                match result {
                    Ok(_) => break,
                    Err(BusServiceError::QuotaExceeded { retry_after_ms }) => {
                        std::thread::sleep(Duration::from_millis(u64::from(retry_after_ms.max(1))));
                    }
                    Err(e) => panic!("publish: {e:?}"),
                }
            }
            next = end;
        }
    }

    pub fn publish_raw(&self, topic: &str, partition: Option<u32>, records: Vec<PublishRecord>) {
        sync(|| {
            self.svc.publish(
                &self.admin(),
                topic,
                PublishBatch {
                    partition,
                    producer: None,
                    records,
                },
            )
        })
        .expect("publish");
    }

    /// Everything of a topic, partition by partition, in log order.
    pub fn read_topic(&self, topic: &str) -> Vec<Rec> {
        let partitions = self.partitions_of(topic);
        let mut out = Vec::new();
        for p in 0..partitions {
            let mut from = 0u64;
            loop {
                let peek = sync(|| {
                    self.svc
                        .peek(&self.admin(), topic, p, from, 2000, 16 * 1024 * 1024)
                })
                .expect("peek");
                if peek.records.is_empty() {
                    break;
                }
                for r in peek.records {
                    from = r.offset + 1;
                    out.push(Rec {
                        partition: p,
                        offset: r.offset,
                        payload: r.payload.to_vec(),
                        key: r.key.map(|k| String::from_utf8_lossy(&k).into_owned()),
                        headers: r
                            .headers
                            .iter()
                            .map(|(k, v)| {
                                (
                                    String::from_utf8_lossy(k).into_owned(),
                                    String::from_utf8_lossy(v).into_owned(),
                                )
                            })
                            .collect(),
                    });
                }
            }
        }
        out
    }

    pub fn partitions_of(&self, topic: &str) -> u32 {
        tentaflow_core::bus::topics::get_topic(&self.db, &self.instance, &self.org, topic)
            .expect("topic row")
            .expect("topic exists")
            .partitions
    }

    /// Records in `topic` (sum of the high watermarks), without reading them.
    pub fn count(&self, topic: &str) -> u64 {
        (0..self.partitions_of(topic))
            .map(|p| {
                sync(|| self.svc.peek(&self.admin(), topic, p, 0, 1, 1 << 20))
                    .map(|r| r.high_watermark)
                    .unwrap_or(0)
            })
            .sum()
    }

    /// The ids of every record of `topic`, in log order. Read through a
    /// consumer group: `peek` is a preview call that returns 100 records at a
    /// time, too slow for a million.
    pub fn ids_of(&self, topic: &str) -> Vec<(u32, u64)> {
        let group = format!("verify-{}", uuid::Uuid::new_v4().simple());
        let handle = sync(|| {
            self.svc.open_consumer(
                &self.admin(),
                &group,
                &[topic.to_string()],
                tentaflow_core::bus::ConsumerConfig {
                    commit_mode: tentaflow_core::bus::groups::CommitMode::Explicit,
                },
            )
        })
        .expect("verification consumer");
        sync(|| handle.start_new_partitions_at(Some(0))).expect("from the start");
        let mut out = Vec::new();
        loop {
            let batch = sync(|| handle.fetch_up_to(8 * 1024 * 1024, 20_000, 0)).expect("fetch");
            if batch.records.is_empty() {
                break;
            }
            out.extend(batch.records.iter().filter_map(|r| parse_id(&r.payload)));
        }
        out
    }

    // -- bridges ------------------------------------------------------------

    pub fn actor(&self) -> Actor<'static> {
        Actor {
            user_id: Some("admin-1"),
            node_id: Some("node-gate"),
        }
    }

    pub fn create_bridge(&self, def: BridgeDef) -> Bridge {
        let routes: Vec<BridgeRoute> = def
            .routes
            .into_iter()
            .map(|r| BridgeRoute {
                route_id: uuid::Uuid::new_v4().to_string(),
                direction: r.direction,
                topic: r.topic,
                enabled: true,
                external: r.external,
                mapping: r.mapping,
                loop_guard: r.loop_guard,
                on_reject: r.on_reject,
                created_at_ms: None,
            })
            .collect();
        let route_ids = routes.iter().map(|r| r.route_id.clone()).collect();
        let config = BridgeConfig {
            name: def.name,
            kind: BridgeKind::Mqtt,
            environment: self.svc.node_environment().as_str().to_string(),
            endpoint: object(def.endpoint),
            tls: object(def.tls),
            auth: object(def.auth),
            limits: def.limits.as_object().cloned(),
            routes,
        };
        let created =
            store::create_bridge(&self.db, &self.instance, &self.org, &config, self.actor())
                .expect("create bridge");
        for (name, value) in &def.secrets {
            store::secret_set(
                &self.db,
                &self.cipher,
                &self.instance,
                &self.org,
                &created.bridge_id,
                name,
                BridgeSecret::new(value.clone()),
                self.actor(),
            )
            .expect("secret");
        }
        Bridge {
            id: created.bridge_id,
            key_uid: created.key_uid,
            route_ids,
        }
    }

    pub fn set_enabled(&self, bridge: &Bridge, enabled: bool) {
        store::set_enabled(
            &self.db,
            &self.instance,
            &self.org,
            &bridge.id,
            enabled,
            self.actor(),
        )
        .expect("enable");
    }

    pub fn set_secret(&self, bridge: &Bridge, name: &str, value: &str) {
        store::secret_set(
            &self.db,
            &self.cipher,
            &self.instance,
            &self.org,
            &bridge.id,
            name,
            BridgeSecret::new(value.to_string()),
            self.actor(),
        )
        .expect("secret");
    }

    pub fn supervisor(&self) -> Arc<BridgeSupervisor> {
        self.supervisor_with(gate_supervisor_config())
    }

    pub fn supervisor_with(&self, config: SupervisorConfig) -> Arc<BridgeSupervisor> {
        let sup = BridgeSupervisor::new(
            self.svc.clone(),
            Arc::new(MqttDriverFactory::new()),
            Some(self.cipher.clone()),
            Arc::new(SystemClock),
            config,
        );
        sup.spawn();
        sup
    }
}

/// The production timings, with a shorter reconcile tick so a test does not
/// wait two seconds to see a bridge start.
pub fn gate_supervisor_config() -> SupervisorConfig {
    SupervisorConfig {
        tick: Duration::from_millis(500),
        replication_required: Some(false),
        ..Default::default()
    }
}

fn object(value: Value) -> Map<String, Value> {
    value.as_object().cloned().unwrap_or_default()
}

#[derive(Debug, Clone)]
pub struct Rec {
    pub partition: u32,
    pub offset: u64,
    pub payload: Vec<u8>,
    pub key: Option<String>,
    pub headers: Vec<(String, String)>,
}

impl Rec {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.as_str())
    }
}

// ---------------------------------------------------------------------------
// Describing a bridge
// ---------------------------------------------------------------------------

pub struct RouteDef {
    pub direction: RouteDirection,
    pub topic: String,
    pub external: Value,
    pub mapping: Value,
    pub loop_guard: Value,
    pub on_reject: Value,
}

impl RouteDef {
    /// TentaBus `topic` to the MQTT topic `mqtt_topic`.
    pub fn out(topic: &str, mqtt_topic: &str, qos: u8) -> Self {
        Self {
            direction: RouteDirection::Out,
            topic: topic.to_string(),
            external: json!({"topic": mqtt_topic, "qos": qos}),
            mapping: Value::Null,
            loop_guard: Value::Null,
            on_reject: Value::Null,
        }
    }

    /// The MQTT `filter` to the TentaBus `topic`.
    pub fn inbound(topic: &str, filter: &str, qos: u8) -> Self {
        Self {
            direction: RouteDirection::In,
            topic: topic.to_string(),
            external: json!({"filters": [filter], "qos": qos}),
            mapping: Value::Null,
            loop_guard: Value::Null,
            on_reject: Value::Null,
        }
    }

    pub fn mapping(mut self, mapping: Value) -> Self {
        self.mapping = mapping;
        self
    }

    pub fn external(mut self, key: &str, value: Value) -> Self {
        self.external[key] = value;
        self
    }

    pub fn on_reject(mut self, on_reject: Value) -> Self {
        self.on_reject = on_reject;
        self
    }

    pub fn loop_guard(mut self, guard: Value) -> Self {
        self.loop_guard = guard;
        self
    }
}

pub struct BridgeDef {
    pub name: String,
    pub endpoint: Value,
    pub tls: Value,
    pub auth: Value,
    pub limits: Value,
    pub routes: Vec<RouteDef>,
    pub secrets: Vec<(String, String)>,
}

impl BridgeDef {
    /// An MQTT bridge to `addr` with the broker's user and password.
    pub fn mqtt(name: &str, b: &Brokers, addr: &Addr, version: &str) -> Self {
        Self {
            name: name.to_string(),
            endpoint: json!({"hosts": [addr.hostport()], "version": version}),
            tls: Value::Null,
            auth: json!({"mechanism": "plain", "username": b.user}),
            limits: Value::Null,
            routes: Vec::new(),
            secrets: vec![("password".to_string(), b.pass.clone())],
        }
    }

    /// An MQTT bridge to an anonymous broker (EMQX).
    pub fn mqtt_anonymous(name: &str, addr: &Addr, version: &str) -> Self {
        Self {
            name: name.to_string(),
            endpoint: json!({"hosts": [addr.hostport()], "version": version}),
            tls: Value::Null,
            auth: json!({"mechanism": "none"}),
            limits: Value::Null,
            routes: Vec::new(),
            secrets: Vec::new(),
        }
    }

    pub fn route(mut self, route: RouteDef) -> Self {
        self.routes.push(route);
        self
    }

    pub fn endpoint(mut self, key: &str, value: Value) -> Self {
        self.endpoint[key] = value;
        self
    }

    pub fn limit(mut self, key: &str, value: Value) -> Self {
        if self.limits.is_null() {
            self.limits = json!({});
        }
        self.limits[key] = value;
        self
    }

    pub fn tls(mut self, tls: Value) -> Self {
        self.tls = tls;
        self
    }

    pub fn auth(mut self, auth: Value) -> Self {
        self.auth = auth;
        self
    }

    pub fn secret(mut self, name: &str, value: &str) -> Self {
        self.secrets.retain(|(n, _)| n != name);
        self.secrets.push((name.to_string(), value.to_string()));
        self
    }

    pub fn no_secrets(mut self) -> Self {
        self.secrets.clear();
        self
    }
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct Bridge {
    pub id: String,
    pub key_uid: String,
    pub route_ids: Vec<String>,
}

pub fn snapshot_of(sup: &BridgeSupervisor, bridge: &Bridge) -> Option<BridgeSnapshot> {
    sup.snapshots()
        .into_iter()
        .find(|(_, s)| s.bridge_id == bridge.id)
        .map(|(_, s)| s)
}

pub fn route_msgs(sup: &BridgeSupervisor, bridge: &Bridge, index: usize) -> u64 {
    snapshot_of(sup, bridge)
        .and_then(|s| {
            s.routes
                .iter()
                .find(|r| r.route_id == bridge.route_ids[index])
                .map(|r| r.msgs)
        })
        .unwrap_or(0)
}

pub fn route_state(sup: &BridgeSupervisor, bridge: &Bridge, index: usize) -> Option<BridgeState> {
    snapshot_of(sup, bridge).and_then(|s| {
        s.routes
            .iter()
            .find(|r| r.route_id == bridge.route_ids[index])
            .map(|r| r.state)
    })
}

pub fn route_error_code(sup: &BridgeSupervisor, bridge: &Bridge, index: usize) -> Option<String> {
    snapshot_of(sup, bridge).and_then(|s| {
        s.routes
            .iter()
            .find(|r| r.route_id == bridge.route_ids[index])
            .and_then(|r| r.last_error.as_ref().map(|e| e.code.clone()))
    })
}

/// Waits until route `index` of `bridge` is `Running` and returns how long
/// that took.
pub async fn wait_running(
    sup: &BridgeSupervisor,
    bridge: &Bridge,
    index: usize,
    within: Duration,
) -> Option<Duration> {
    let started = Instant::now();
    wait_until(within, || {
        route_state(sup, bridge, index) == Some(BridgeState::Running)
    })
    .await
    .then(|| started.elapsed())
}

// ---------------------------------------------------------------------------
// Raw MQTT clients: the wire as a foreign client sees it
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct Wire {
    pub topic: String,
    pub payload: Vec<u8>,
    pub props: Vec<(String, String)>,
    pub content_type: Option<String>,
    pub retain: bool,
    pub qos: u8,
}

impl Wire {
    pub fn prop(&self, name: &str) -> Option<&str> {
        self.props
            .iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.as_str())
    }
}

/// A subscriber outside the bridge. With a persistent session
/// (`clean = false`) what is published while it reconnects is queued for it.
pub struct Tap {
    pub seen: Arc<Mutex<Vec<Wire>>>,
    /// The `(partition, sequence)` of every message in arrival order, kept
    /// even when `store` is off.
    pub ids: Arc<Mutex<Vec<(u32, u64)>>>,
    pub count: Arc<AtomicU64>,
    stop: Arc<AtomicBool>,
}

pub struct TapOptions {
    pub v5: bool,
    pub clean: bool,
    pub store: bool,
    pub client_id: Option<String>,
    pub credentials: bool,
}

impl Default for TapOptions {
    fn default() -> Self {
        Self {
            v5: true,
            clean: true,
            store: true,
            client_id: None,
            credentials: true,
        }
    }
}

impl Tap {
    pub async fn start(b: &Brokers, addr: &Addr, filter: &str, options: TapOptions) -> Tap {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let count = Arc::new(AtomicU64::new(0));
        let ids = Arc::new(Mutex::new(Vec::new()));
        let stop = Arc::new(AtomicBool::new(false));
        let id = options
            .client_id
            .clone()
            .unwrap_or_else(|| format!("tap-{}", &uuid::Uuid::new_v4().to_string()[..13]));
        let (user, pass) = (b.user.clone(), b.pass.clone());
        let (host, port) = (addr.host.clone(), addr.port);
        let filter = filter.to_string();
        let (s, c, st, idv) = (seen.clone(), count.clone(), stop.clone(), ids.clone());
        let ready = Arc::new(AtomicBool::new(false));
        let r = ready.clone();
        if options.v5 {
            tokio::spawn(async move {
                use rumqttc::v5::mqttbytes::v5::Packet;
                use rumqttc::v5::mqttbytes::QoS;
                use rumqttc::v5::{AsyncClient, Event, MqttOptions};
                let mut o = MqttOptions::new(id, host, port);
                o.set_keep_alive(Duration::from_secs(5));
                o.set_clean_start(options.clean);
                if !options.clean {
                    o.set_session_expiry_interval(Some(3600));
                }
                if options.credentials {
                    o.set_credentials(user, pass);
                }
                let (client, mut el) = AsyncClient::new(o, 1024);
                while !st.load(Ordering::Relaxed) {
                    match tokio::time::timeout(Duration::from_millis(200), el.poll()).await {
                        Ok(Ok(Event::Incoming(Packet::ConnAck(_)))) => {
                            let _ = client.subscribe(&filter, QoS::AtLeastOnce).await;
                        }
                        Ok(Ok(Event::Incoming(Packet::SubAck(_)))) => {
                            r.store(true, Ordering::SeqCst)
                        }
                        Ok(Ok(Event::Incoming(Packet::Publish(p)))) => {
                            c.fetch_add(1, Ordering::Relaxed);
                            if let Some(id) = parse_id(&p.payload) {
                                idv.lock().push(id);
                            }
                            if options.store {
                                let props = p.properties.clone().unwrap_or_default();
                                s.lock().push(Wire {
                                    topic: String::from_utf8_lossy(&p.topic).into_owned(),
                                    payload: p.payload.to_vec(),
                                    props: props.user_properties.clone(),
                                    content_type: props.content_type.clone(),
                                    retain: p.retain,
                                    qos: p.qos as u8,
                                });
                            }
                        }
                        Ok(Ok(_)) | Err(_) => {}
                        Ok(Err(_)) => tokio::time::sleep(Duration::from_millis(100)).await,
                    }
                }
                let _ = client.try_disconnect();
            });
        } else {
            tokio::spawn(async move {
                use rumqttc::{AsyncClient, Event, MqttOptions, Packet, QoS};
                let mut o = MqttOptions::new(id, host, port);
                o.set_keep_alive(Duration::from_secs(5));
                o.set_clean_session(options.clean);
                if options.credentials {
                    o.set_credentials(user, pass);
                }
                let (client, mut el) = AsyncClient::new(o, 1024);
                while !st.load(Ordering::Relaxed) {
                    match tokio::time::timeout(Duration::from_millis(200), el.poll()).await {
                        Ok(Ok(Event::Incoming(Packet::ConnAck(_)))) => {
                            let _ = client.subscribe(&filter, QoS::AtLeastOnce).await;
                        }
                        Ok(Ok(Event::Incoming(Packet::SubAck(_)))) => {
                            r.store(true, Ordering::SeqCst)
                        }
                        Ok(Ok(Event::Incoming(Packet::Publish(p)))) => {
                            c.fetch_add(1, Ordering::Relaxed);
                            if let Some(id) = parse_id(&p.payload) {
                                idv.lock().push(id);
                            }
                            if options.store {
                                s.lock().push(Wire {
                                    topic: p.topic.clone(),
                                    payload: p.payload.to_vec(),
                                    props: Vec::new(),
                                    content_type: None,
                                    retain: p.retain,
                                    qos: p.qos as u8,
                                });
                            }
                        }
                        Ok(Ok(_)) | Err(_) => {}
                        Ok(Err(_)) => tokio::time::sleep(Duration::from_millis(100)).await,
                    }
                }
                let _ = client.try_disconnect();
            });
        }
        assert!(
            wait_until(Duration::from_secs(20), || ready.load(Ordering::SeqCst)).await,
            "the tap did not get its subscription"
        );
        Tap {
            seen,
            ids,
            count,
            stop,
        }
    }

    pub fn len(&self) -> usize {
        self.count.load(Ordering::Relaxed) as usize
    }

    pub fn wires(&self) -> Vec<Wire> {
        self.seen.lock().clone()
    }

    pub fn ids(&self) -> Vec<(u32, u64)> {
        self.ids.lock().clone()
    }

    pub async fn wait_for(&self, n: usize, within: Duration) -> bool {
        wait_until(within, || self.len() >= n).await
    }
}

impl Drop for Tap {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

/// One message a raw publisher sends.
#[derive(Debug, Clone)]
pub struct Feed {
    pub topic: String,
    pub payload: Bytes,
    pub props: Vec<(String, String)>,
    pub content_type: Option<String>,
    pub retain: bool,
    pub qos: u8,
}

/// Publishes `count` messages made by `make(i)` at QoS 1 (or 0) and returns
/// when the broker acknowledged every one. A connection lost on the way is
/// re-made and what was not acknowledged is sent again (that is what a real
/// client does, and it can duplicate: the receivers count that).
pub async fn feed(
    b: &Brokers,
    addr: &Addr,
    v5: bool,
    count: u64,
    window: usize,
    make: impl Fn(u64) -> Feed + Send + Sync + 'static,
) -> Result<(), String> {
    feed_paced(b, addr, v5, count, window, 0, make).await
}

/// `feed` at about `rate` messages a second (0: as fast as the window allows).
pub async fn feed_paced(
    b: &Brokers,
    addr: &Addr,
    v5: bool,
    count: u64,
    window: usize,
    rate: u64,
    make: impl Fn(u64) -> Feed + Send + Sync + 'static,
) -> Result<(), String> {
    let started = tokio::time::Instant::now();
    let pace = move |i: u64| {
        if rate > 0 && i % 50 == 49 {
            let due = started + Duration::from_secs_f64((i + 1) as f64 / rate as f64);
            Some(due)
        } else {
            None
        }
    };
    let id = format!("feed-{}", &uuid::Uuid::new_v4().to_string()[..13]);
    let (user, pass) = (b.user.clone(), b.pass.clone());
    let (host, port) = (addr.host.clone(), addr.port);
    let acked = Arc::new(AtomicU64::new(0));
    let a = acked.clone();
    let stop = Arc::new(AtomicBool::new(false));
    let st = stop.clone();
    // The event loop must run while the publish calls wait for room.
    let poller = if v5 {
        use rumqttc::v5::mqttbytes::v5::Packet;
        use rumqttc::v5::mqttbytes::v5::PublishProperties;
        use rumqttc::v5::mqttbytes::QoS;
        use rumqttc::v5::{AsyncClient, Event, MqttOptions};
        let mut o = MqttOptions::new(id, host, port);
        o.set_keep_alive(Duration::from_secs(5));
        o.set_clean_start(false);
        o.set_session_expiry_interval(Some(600));
        o.set_credentials(user, pass);
        o.set_outgoing_inflight_upper_limit(window as u16);
        let (client, mut el) = AsyncClient::new(o, window.max(16) * 2);
        let handle = tokio::spawn(async move {
            while !st.load(Ordering::Relaxed) {
                match tokio::time::timeout(Duration::from_millis(500), el.poll()).await {
                    Ok(Ok(Event::Incoming(Packet::PubAck(_)))) => {
                        a.fetch_add(1, Ordering::Relaxed);
                    }
                    Ok(Ok(_)) | Err(_) => {}
                    Ok(Err(_)) => tokio::time::sleep(Duration::from_millis(100)).await,
                }
            }
        });
        for i in 0..count {
            if let Some(due) = pace(i) {
                tokio::time::sleep_until(due).await;
            }
            let m = make(i);
            let props = PublishProperties {
                user_properties: m.props.clone(),
                content_type: m.content_type.clone(),
                ..Default::default()
            };
            let qos = if m.qos == 0 {
                QoS::AtMostOnce
            } else {
                QoS::AtLeastOnce
            };
            client
                .publish_with_properties(m.topic, qos, m.retain, m.payload, props)
                .await
                .map_err(|e| e.to_string())?;
        }
        handle
    } else {
        use rumqttc::{AsyncClient, Event, MqttOptions, Packet, QoS};
        let mut o = MqttOptions::new(id, host, port);
        o.set_keep_alive(Duration::from_secs(5));
        o.set_clean_session(false);
        o.set_credentials(user, pass);
        o.set_inflight(window as u16);
        let (client, mut el) = AsyncClient::new(o, window.max(16) * 2);
        let handle = tokio::spawn(async move {
            while !st.load(Ordering::Relaxed) {
                match tokio::time::timeout(Duration::from_millis(500), el.poll()).await {
                    Ok(Ok(Event::Incoming(Packet::PubAck(_)))) => {
                        a.fetch_add(1, Ordering::Relaxed);
                    }
                    Ok(Ok(_)) | Err(_) => {}
                    Ok(Err(_)) => tokio::time::sleep(Duration::from_millis(100)).await,
                }
            }
        });
        for i in 0..count {
            if let Some(due) = pace(i) {
                tokio::time::sleep_until(due).await;
            }
            let m = make(i);
            let qos = if m.qos == 0 {
                QoS::AtMostOnce
            } else {
                QoS::AtLeastOnce
            };
            client
                .publish(m.topic, qos, m.retain, m.payload.to_vec())
                .await
                .map_err(|e| e.to_string())?;
        }
        handle
    };
    let qos0 = make(0).qos == 0;
    let done = if qos0 {
        tokio::time::sleep(Duration::from_millis(300)).await;
        true
    } else {
        wait_until(Duration::from_secs(300), || {
            acked.load(Ordering::Relaxed) >= count
        })
        .await
    };
    stop.store(true, Ordering::Relaxed);
    let _ = poller.await;
    if done {
        Ok(())
    } else {
        Err(format!(
            "only {} of {count} messages were acknowledged",
            acked.load(Ordering::Relaxed)
        ))
    }
}

/// A retained message put on the broker by a raw client.
pub async fn publish_retained(b: &Brokers, addr: &Addr, topic: &str, payload: &[u8]) {
    feed(b, addr, false, 1, 4, {
        let (topic, payload) = (topic.to_string(), Bytes::from(payload.to_vec()));
        move |_| Feed {
            topic: topic.clone(),
            payload: payload.clone(),
            props: Vec::new(),
            content_type: None,
            retain: true,
            qos: 1,
        }
    })
    .await
    .expect("retained publish");
}

// ---------------------------------------------------------------------------
// A node as a child process, and the TentaBus -> broker -> TentaBus loop
// ---------------------------------------------------------------------------
// The loop is the G-0 workload and the `kill -9` chaos test: a child process
// (this very test or bench binary started again with `TF_BRIDGE_CHILD=1`) is a
// TentaFlow node with a persistent engine, an out bridge (topic A to an MQTT
// topic) and an in bridge (the MQTT topic to topic B), and a generator that
// fills A with `total` messages. The parent sits outside: it restarts the
// broker, kills the child with SIGKILL, starts it again on the same
// directory, and in the end compares what B holds with what was generated.

pub const CHILD_ENV: &str = "TF_BRIDGE_CHILD";

#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct Progress {
    pub published: u64,
    pub in_count: u64,
    pub out_state: String,
    pub in_state: String,
    pub out_msgs: u64,
    pub in_msgs: u64,
    /// "errors / last error code" of the two routes in this life of the node.
    pub out_errors: String,
    pub in_errors: String,
    pub rss_kib: u64,
    pub ts_ms: i64,
}

fn child_var(name: &str) -> String {
    std::env::var(name).unwrap_or_else(|_| panic!("{name} is not set for the child node"))
}

fn errors_of(sup: &BridgeSupervisor, bridge: &Bridge) -> String {
    snapshot_of(sup, bridge)
        .and_then(|s| s.routes.first().cloned())
        .map(|r| {
            format!(
                "{} / {}",
                r.errors,
                r.last_error.map(|e| e.code).unwrap_or_default()
            )
        })
        .unwrap_or_default()
}

/// What the child does. Runs until the parent creates `<dir>/stop`.
pub async fn run_child() {
    let dir = PathBuf::from(child_var("TF_CHILD_DIR"));
    let instance = child_var("TF_CHILD_INSTANCE");
    let run = child_var("TF_CHILD_RUN");
    let addr = Addr::parse(&child_var("TF_CHILD_BROKER"));
    let total: u64 = child_var("TF_CHILD_TOTAL").parse().expect("total");
    let size: usize = child_var("TF_CHILD_SIZE").parse().expect("size");
    let rate: u64 = child_var("TF_CHILD_RATE").parse().expect("rate");
    let b = brokers();
    let (topic_a, topic_b) = (format!("loop.{run}.a"), format!("loop.{run}.b"));
    let mqtt = format!("loop/{run}/data");

    let rig = Arc::new(Rig::with(RigOptions {
        dir: Some(dir.clone()),
        instance: Some(instance),
        retention_sweep: None,
    }));
    let marker = dir.join("bridges.json");
    let first_start = !marker.exists();
    let (out_bridge, in_bridge): (Bridge, Bridge) = if first_start {
        rig.topic(&topic_a, 1);
        rig.topic(&topic_b, 1);
        let out_bridge = rig.create_bridge(
            BridgeDef::mqtt(&format!("loop-out-{run}"), &b, &addr, "v5")
                .route(RouteDef::out(&topic_a, &mqtt, 1)),
        );
        let in_bridge = rig.create_bridge(
            BridgeDef::mqtt(&format!("loop-in-{run}"), &b, &addr, "v5")
                .route(RouteDef::inbound(&topic_b, &mqtt, 1)),
        );
        rig.set_enabled(&out_bridge, true);
        rig.set_enabled(&in_bridge, true);
        std::fs::write(
            &marker,
            serde_json::to_vec(&(&out_bridge, &in_bridge)).unwrap(),
        )
        .unwrap();
        (out_bridge, in_bridge)
    } else {
        serde_json::from_slice(&std::fs::read(&marker).unwrap()).expect("bridges.json")
    };
    let sup = rig.supervisor();
    if first_start {
        // The in route's subscription must exist before the first message
        // leaves, or the broker has nobody to keep it for.
        assert!(
            wait_running(&sup, &in_bridge, 0, Duration::from_secs(60))
                .await
                .is_some(),
            "the in route never ran"
        );
        tokio::time::sleep(Duration::from_millis(500)).await;
    }

    // Start again after the highest id the topic holds, not after its record
    // count: once an earlier kill -9 made the generator start below what had
    // survived, the topic holds repeats of its own, and the count then runs
    // ahead of the ids and would skip some.
    let resume = if first_start {
        0
    } else {
        rig.ids_of(&topic_a)
            .into_iter()
            .map(|(_, seq)| seq)
            .max()
            .map_or(0, |highest| highest + 1)
    };
    let published = Arc::new(AtomicU64::new(resume));
    {
        let (rig, topic_a, published) = (rig.clone(), topic_a.clone(), published.clone());
        tokio::spawn(async move {
            let mut next = published.load(Ordering::Relaxed);
            let started = Instant::now();
            let from = next;
            while next < total {
                let end = (next + 500).min(total);
                rig.publish_seq(&topic_a, 0, next..end, size, &[], false);
                next = end;
                published.store(next, Ordering::Relaxed);
                if rate > 0 {
                    let due = Duration::from_secs_f64((next - from) as f64 / rate as f64);
                    if let Some(wait) = due.checked_sub(started.elapsed()) {
                        tokio::time::sleep(wait).await;
                    }
                }
            }
        });
    }

    loop {
        let state_of = |bridge: &Bridge| {
            route_state(&sup, bridge, 0)
                .map(|s| s.as_str().to_string())
                .unwrap_or_default()
        };
        let progress = Progress {
            published: published.load(Ordering::Relaxed),
            in_count: rig.count(&topic_b),
            out_state: state_of(&out_bridge),
            in_state: state_of(&in_bridge),
            out_msgs: route_msgs(&sup, &out_bridge, 0),
            in_msgs: route_msgs(&sup, &in_bridge, 0),
            out_errors: errors_of(&sup, &out_bridge),
            in_errors: errors_of(&sup, &in_bridge),
            rss_kib: rss_kib(),
            ts_ms: now_ms(),
        };
        let tmp = dir.join("progress.tmp");
        std::fs::write(&tmp, serde_json::to_vec(&progress).unwrap()).unwrap();
        std::fs::rename(&tmp, dir.join("progress.json")).unwrap();
        if dir.join("stop").exists() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    sup.close(Duration::from_secs(5)).await;
    // A normal stop of the engine flushes its logs; only the kill -9 events
    // are abrupt.
    rig.svc.shutdown();
    std::process::exit(0);
}

/// Entry of the child for a harness that has no test runner (a bench `main`).
pub fn child_main() {
    // `TENTAFLOW_BRIDGE_LOG=debug` puts the node's own log in its child log.
    if let Ok(level) = std::env::var("TENTAFLOW_BRIDGE_LOG") {
        if let Ok(level) = level.parse::<tracing::Level>() {
            let _ = tracing_subscriber::fmt()
                .with_max_level(level)
                .with_ansi(false)
                .try_init();
        }
    }
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(4)
        .enable_all()
        .build()
        .expect("runtime")
        .block_on(run_child());
}

#[derive(Debug, Clone)]
pub struct LoopSpec {
    pub total: u64,
    pub size: usize,
    pub restarts: usize,
    pub kills: usize,
    /// Messages a second the generator makes (0: as fast as it can).
    pub rate: u64,
    /// Where the bridges connect (the broker, or a proxy in front of it).
    pub broker: Addr,
    /// The arguments that make this binary run `run_child`.
    pub child_args: Vec<String>,
    /// Give up after this long.
    pub limit: Duration,
}

#[derive(Debug, Clone)]
pub struct EventRecord {
    pub kind: &'static str,
    pub at_in_count: u64,
    /// From the event to both routes `running` again.
    pub recovery: Duration,
    /// How long the broker (or the node) was away.
    pub away: Duration,
    /// Duplicates the wire gained between the event and 5 s after the
    /// routes ran again.
    pub wire_dups: usize,
}

#[derive(Debug, Clone, Default)]
pub struct LoopReport {
    pub total: u64,
    pub elapsed: Duration,
    pub wire: Quality,
    pub inbound: Quality,
    /// What topic A itself holds: after a kill -9 the generator resumes from
    /// what survived on disk, so a record the pump had already forwarded can
    /// be generated (and forwarded) again. Those duplicates are not the
    /// bridge's.
    pub source: Quality,
    pub events: Vec<EventRecord>,
    pub peak_rss_kib: u64,
    pub child_log: PathBuf,
}

impl LoopReport {
    pub fn summary(&self) -> String {
        let mut text = format!(
            "total={} elapsed={:.1}s ({:.0} msg/s end to end) wire: unique={} dup={} lost={} order_violations={}; \
             topic B: unique={} dup={} lost={} order_violations={}; peak child rss={} MiB",
            self.total,
            self.elapsed.as_secs_f64(),
            self.total as f64 / self.elapsed.as_secs_f64(),
            self.wire.unique,
            self.wire.duplicates,
            self.wire.lost.len(),
            self.wire.order_violations,
            self.inbound.unique,
            self.inbound.duplicates,
            self.inbound.lost.len(),
            self.inbound.order_violations,
            self.peak_rss_kib / 1024,
        );
        text.push_str(&format!(
            "; topic A holds {} duplicates of its own (generator resumed after a kill)",
            self.source.duplicates
        ));
        for e in &self.events {
            text.push_str(&format!(
                "\n  event {} at B={}: away {:.1}s, running again after {:.1}s",
                e.kind,
                e.at_in_count,
                e.away.as_secs_f64(),
                e.recovery.as_secs_f64()
            ));
        }
        text
    }
}

fn read_progress(dir: &Path) -> Option<Progress> {
    serde_json::from_slice(&std::fs::read(dir.join("progress.json")).ok()?).ok()
}

fn spawn_child(
    spec: &LoopSpec,
    dir: &Path,
    instance: &str,
    run: &str,
    n: usize,
) -> std::process::Child {
    let log = std::fs::File::create(dir.join(format!("child-{n}.log"))).expect("child log");
    let err = log.try_clone().expect("log handle");
    Command::new(std::env::current_exe().expect("current exe"))
        .args(&spec.child_args)
        .env(CHILD_ENV, "1")
        .env("TF_CHILD_DIR", dir)
        .env("TF_CHILD_INSTANCE", instance)
        .env("TF_CHILD_RUN", run)
        .env("TF_CHILD_BROKER", spec.broker.hostport())
        .env("TF_CHILD_TOTAL", spec.total.to_string())
        .env("TF_CHILD_SIZE", spec.size.to_string())
        .env("TF_CHILD_RATE", spec.rate.to_string())
        .stdout(log)
        .stderr(err)
        .spawn()
        .expect("child starts")
}

/// Waits until a progress file written after `since_ms` says both routes run.
async fn wait_both_running(dir: &Path, since_ms: i64, within: Duration) -> Option<Duration> {
    let started = Instant::now();
    wait_until(within, || {
        read_progress(dir).is_some_and(|p| {
            p.ts_ms >= since_ms && p.out_state == "running" && p.in_state == "running"
        })
    })
    .await
    .then(|| started.elapsed())
}

/// The G-0 workload: `total` messages TentaBus -> broker -> TentaBus with
/// `restarts` broker restarts and `kills` SIGKILLs of the node in between.
pub async fn loop_scenario(b: &Brokers, spec: &LoopSpec) -> LoopReport {
    let run = uuid::Uuid::new_v4().simple().to_string()[..10].to_string();
    let tmp = tempfile::tempdir().expect("dir");
    let dir = tmp.path().to_path_buf();
    let instance = new_instance_id();
    let mqtt = format!("loop/{run}/data");
    let tap = Tap::start(
        b,
        &b.plain,
        &mqtt,
        TapOptions {
            store: false,
            clean: false,
            client_id: Some(format!("tap-loop-{run}")),
            ..Default::default()
        },
    )
    .await;

    let started = Instant::now();
    let mut child_no = 0usize;
    let mut child = spawn_child(spec, &dir, &instance, &run, child_no);

    // Alternate: restart, restart, kill, restart ... at even steps of progress.
    let mut plan: Vec<&'static str> = Vec::new();
    let (mut r, mut k) = (spec.restarts, spec.kills);
    while r + k > 0 {
        if r > 0 && (plan.len() % 3 != 2 || k == 0) {
            plan.push("broker_restart");
            r -= 1;
        } else {
            plan.push("kill_9");
            k -= 1;
        }
    }
    let step = spec.total / (plan.len() as u64 + 1);
    let mut next_event = 0usize;
    let mut report = LoopReport {
        total: spec.total,
        child_log: dir.join("child-0.log"),
        ..Default::default()
    };

    let mut last_in = 0u64;
    let mut last_change = Instant::now();
    let mut last_report = Instant::now();
    loop {
        if started.elapsed() >= spec.limit {
            // Keep the child logs of a run that did not finish readable too.
            let keep = std::env::temp_dir().join(format!("tf-bridge-loop-{run}"));
            let _ = std::fs::create_dir_all(&keep);
            for n in 0..=child_no {
                let _ = std::fs::copy(
                    dir.join(format!("child-{n}.log")),
                    keep.join(format!("child-{n}.log")),
                );
            }
            // What the engine holds once the node is gone: whether the source
            // topic or topic B lacks what the wire lacks.
            let _ = child.kill();
            let _ = child.wait();
            let rig = Rig::with(RigOptions {
                dir: Some(dir.clone()),
                instance: Some(instance.clone()),
                retention_sweep: None,
            });
            let source = quality(&rig.ids_of(&format!("loop.{run}.a")), 1, spec.total);
            let inbound = quality(&rig.ids_of(&format!("loop.{run}.b")), 1, spec.total);
            eprintln!(
                "[loop] diagnosis: source topic holds {} records, {} unique, {} repeated; lacks {} ids (first {:?}), topic B lacks {} ids (first {:?})",
                source.total,
                source.unique,
                source.duplicates,
                source.lost.len(),
                &source.lost[..source.lost.len().min(5)],
                inbound.lost.len(),
                &inbound.lost[..inbound.lost.len().min(5)]
            );
            panic!(
                "the loop did not finish in {:?} (child logs in {}): {}",
                spec.limit,
                keep.display(),
                read_progress(&dir)
                    .map(|p| format!("{p:?}"))
                    .unwrap_or_default()
            );
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
        let Some(p) = read_progress(&dir) else {
            continue;
        };
        report.peak_rss_kib = report.peak_rss_kib.max(p.rss_kib);
        if p.in_count != last_in {
            last_in = p.in_count;
            last_change = Instant::now();
        }
        if next_event < plan.len() && p.in_count >= step * (next_event as u64 + 1) {
            let kind = plan[next_event];
            next_event += 1;
            let at = p.in_count;
            let event_started = Instant::now();
            let dups_before = quality(&tap.ids(), 1, 0).duplicates;
            let away;
            if kind == "broker_restart" {
                let broker = b.clone();
                away = tokio::task::spawn_blocking(move || broker.restart())
                    .await
                    .expect("restart");
            } else {
                child.kill().expect("kill -9");
                let _ = child.wait();
                away = event_started.elapsed();
                child_no += 1;
                child = spawn_child(spec, &dir, &instance, &run, child_no);
            }
            let since = now_ms();
            let recovery = wait_both_running(&dir, since, Duration::from_secs(60))
                .await
                .unwrap_or_else(|| Duration::from_secs(9999));
            tokio::time::sleep(Duration::from_secs(5)).await;
            let wire_dups = quality(&tap.ids(), 1, 0)
                .duplicates
                .saturating_sub(dups_before);
            report.events.push(EventRecord {
                kind,
                at_in_count: at,
                recovery: away + recovery,
                away,
                wire_dups,
            });
            eprintln!(
                "[loop] {kind} at B={at}: away {:.1}s, both routes running {:.1}s after, {wire_dups} duplicates on the wire",
                away.as_secs_f64(),
                recovery.as_secs_f64()
            );
            continue;
        }
        let all_events_done = next_event >= plan.len();
        if all_events_done
            && p.published >= spec.total
            && last_change.elapsed() > Duration::from_secs(8)
        {
            // Done when what B holds has stopped growing and the wire has
            // everything. B's count includes duplicates, so it cannot say
            // by itself that every message has arrived.
            let wire = quality(&tap.ids(), 1, spec.total);
            if wire.lost.is_empty() {
                eprintln!("[loop] settled: {p:?}");
                break;
            }
            if last_report.elapsed() > Duration::from_secs(15) {
                last_report = Instant::now();
                eprintln!(
                    "[loop] waiting: the wire lacks {} ids, first {:?}; {p:?}",
                    wire.lost.len(),
                    &wire.lost[..wire.lost.len().min(5)]
                );
            }
        }
    }
    report.elapsed = started.elapsed();

    std::fs::write(dir.join("stop"), b"stop").unwrap();
    let _ = tokio::task::spawn_blocking(move || {
        let _ = child.wait();
    })
    .await;

    report.wire = quality(&tap.ids(), 1, spec.total);
    // The engine is read from here once the node has gone.
    let rig = Rig::with(RigOptions {
        dir: Some(dir.clone()),
        instance: Some(instance),
        retention_sweep: None,
    });
    let ids = rig.ids_of(&format!("loop.{run}.b"));
    report.inbound = quality(&ids, 1, spec.total);
    report.source = quality(&rig.ids_of(&format!("loop.{run}.a")), 1, spec.total);
    // Keep the child logs of a failed run readable.
    let keep = std::env::temp_dir().join(format!("tf-bridge-loop-{run}"));
    let _ = std::fs::create_dir_all(&keep);
    for n in 0..=child_no {
        let _ = std::fs::copy(
            dir.join(format!("child-{n}.log")),
            keep.join(format!("child-{n}.log")),
        );
    }
    report.child_log = keep;
    report
}
