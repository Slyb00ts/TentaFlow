// =============================================================================
// File: bus/bridge/test_support.rs - a real engine, a bridge and a MockDriver
// =============================================================================
// What the runtime tests stand on: an in-memory platform database with the
// real migrations, a `BusService` that allows everything (the authorizer is
// not what these tests are about), a bridge created through `store` (so its
// key is a real bridge key), the `MockDriver`, and a coordinator whose roles a
// test sets by hand.
// =============================================================================

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use serde_json::{json, Value};
use tentaflow_protocol::environment::NodeEnvironment;

use crate::auth::actor::ActorKind;
use crate::bus::instance::BusInstanceId;
use crate::bus::topics::{self, TopicOptions};
use crate::bus::{
    AckOutcome, BusAction, BusAuthorizer, BusCallContext, BusInitConfig, BusService,
    BusServiceError, PartitionRole, PublishBatch, PublishRecord, ReplError, ReplicationCoordinator,
    ReplicationSnapshot, WriteTerm, DEFAULT_PUBLISH_ACK_TIMEOUT,
};
use crate::db::repository::bus_bridges::DbBusBridge;
use crate::db::DbPool;

use super::backoff::ManualClock;
use super::driver::mock::{MockDriver, MockFactory};
use super::driver::{DriverSpec, SharedConnection};
use super::mapping::{RouteMapping, WireIdentity};
use super::model::{BridgeConfig, BridgeKind, BridgeRoute, RouteDirection};
use super::pump::{PumpEnv, PumpLimits, PumpTimings, RouteRuntime};
use super::status::PumpStats;
use super::store::{self, Actor};
use super::supervisor::{BridgeSupervisor, SupervisorConfig};
use super::BRIDGE_ORIGIN;

pub const INSTANCE: &str = "tentabus-00000001";
pub const ORG: &str = "org-default";

pub struct AllowAll;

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

/// A coordinator whose roles a test sets: a default for every partition and an
/// override per `(topic, partition)`.
pub struct Roles {
    default: parking_lot::Mutex<PartitionRole>,
    per: parking_lot::Mutex<HashMap<(String, u32), PartitionRole>>,
    /// While set, every write is refused at preflight (a retryable failure:
    /// the role itself still reads as leader).
    fail_preflight: std::sync::atomic::AtomicBool,
    /// While set, writes to this `(topic, partition)` are refused at preflight.
    fail_partition: parking_lot::Mutex<Option<(String, u32)>>,
    /// Runs once, inside the next write that reaches its acknowledgement wait:
    /// a test uses it to change something DURING a batch.
    on_await: parking_lot::Mutex<Option<Box<dyn FnOnce() + Send>>>,
    /// How many writes reached the acknowledgement wait (one per publish call
    /// per partition).
    writes: std::sync::atomic::AtomicUsize,
    /// The topics the replicated assignments name (`instance_assignments`).
    assigned: parking_lot::Mutex<Vec<String>>,
    /// While set, the assignments cannot be read.
    assignments_unreadable: std::sync::atomic::AtomicBool,
}

impl Roles {
    pub fn leader() -> Arc<Self> {
        Arc::new(Self {
            default: parking_lot::Mutex::new(PartitionRole::Leader { epoch: 1 }),
            per: parking_lot::Mutex::new(HashMap::new()),
            fail_preflight: std::sync::atomic::AtomicBool::new(false),
            fail_partition: parking_lot::Mutex::new(None),
            on_await: parking_lot::Mutex::new(None),
            writes: std::sync::atomic::AtomicUsize::new(0),
            assigned: parking_lot::Mutex::new(Vec::new()),
            assignments_unreadable: std::sync::atomic::AtomicBool::new(false),
        })
    }
    /// While set, reading the cluster's assignments fails.
    pub fn fail_assignments(&self, fail: bool) {
        self.assignments_unreadable
            .store(fail, std::sync::atomic::Ordering::SeqCst);
    }
    /// The cluster's assignments hold a placement of `topic`, whatever this
    /// node's own rows say.
    pub fn assign(&self, topic: &str) {
        self.assigned.lock().push(topic.to_string());
    }
    /// While `fail` is set every write is refused at preflight.
    pub fn fail_writes(&self, fail: bool) {
        self.fail_preflight
            .store(fail, std::sync::atomic::Ordering::SeqCst);
    }
    /// While set, writes to this partition of `topic` (and no other) are
    /// refused at preflight; `None` ends it.
    pub fn fail_partition(&self, which: Option<(&str, u32)>) {
        *self.fail_partition.lock() =
            which.map(|(topic, partition)| (topic.to_string(), partition));
    }
    pub fn once_during_write(&self, hook: impl FnOnce() + Send + 'static) {
        *self.on_await.lock() = Some(Box::new(hook));
    }
    pub fn set(&self, topic: &str, partition: u32, role: PartitionRole) {
        self.per.lock().insert((topic.to_string(), partition), role);
    }
    pub fn follower(epoch: u32) -> PartitionRole {
        PartitionRole::Follower {
            leader_node_id: "other-node".to_string(),
            epoch,
        }
    }
    fn role_of(&self, topic: &str, partition: u32) -> PartitionRole {
        self.per
            .lock()
            .get(&(topic.to_string(), partition))
            .cloned()
            .unwrap_or_else(|| self.default.lock().clone())
    }
}

impl ReplicationCoordinator for Roles {
    fn role(&self, _org: &str, topic: &str, partition: u32) -> PartitionRole {
        self.role_of(topic, partition)
    }
    fn preflight(
        &self,
        _org: &str,
        topic: &str,
        partition: u32,
        _acks: topics::Acks,
    ) -> Result<u32, ReplError> {
        if self
            .fail_preflight
            .load(std::sync::atomic::Ordering::SeqCst)
            || self
                .fail_partition
                .lock()
                .as_ref()
                .is_some_and(|(t, p)| t == topic && *p == partition)
        {
            return Err(ReplError::NotAReplica {
                topic: topic.to_string(),
                partition,
                node_id: "local".to_string(),
            });
        }
        match self.role_of(topic, partition) {
            PartitionRole::Leader { epoch } => Ok(epoch),
            _ => Err(ReplError::NotAReplica {
                topic: topic.to_string(),
                partition,
                node_id: "local".to_string(),
            }),
        }
    }
    fn await_acks_rule(
        &self,
        _org: &str,
        _topic: &str,
        _partition: u32,
        next_offset: u64,
        _rule: topics::WriteRule,
        _term: WriteTerm,
        _timeout: Duration,
    ) -> Result<AckOutcome, ReplError> {
        self.writes
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        if let Some(hook) = self.on_await.lock().take() {
            hook();
        }
        Ok(AckOutcome {
            acked_nodes: 1,
            required: 1,
            hw: next_offset,
        })
    }
    fn note_offset_commit(&self, _: &str, _: &str, _: &str, _: u32, _: u64, _: u32) {}
    fn note_dlq_handled(&self, _: &str, _: &str, _: u32, _: u64) {}
    fn evict_node_from_replica_sets(&self, _: &str, _: &'static str) -> Result<u32, ReplError> {
        Ok(0)
    }
    fn transfer_leader(&self, _: &str, _: &str, _: u32, _: &str) -> Result<u32, ReplError> {
        Ok(0)
    }
    fn add_replicas(
        &self,
        _: &str,
        _: &str,
        _: u32,
        _: u32,
        _: &[String],
    ) -> Result<u32, ReplError> {
        Ok(0)
    }
    fn reassign(&self, _: &str, _: &str, _: Option<u32>, _: &[String]) -> Result<u32, ReplError> {
        Ok(0)
    }
    fn snapshot(&self, _: &str, _: Option<&str>) -> ReplicationSnapshot {
        ReplicationSnapshot::default()
    }
    fn local_node_id(&self) -> String {
        "node-test".to_string()
    }
    fn instance_assignments(
        &self,
    ) -> Result<Vec<crate::bus::replication::assignment::PartitionAssignment>, ReplError> {
        if self
            .assignments_unreadable
            .load(std::sync::atomic::Ordering::SeqCst)
        {
            return Err(ReplError::NoAssignment {
                topic: String::new(),
                partition: 0,
            });
        }
        Ok(self
            .assigned
            .lock()
            .iter()
            .map(
                |topic| crate::bus::replication::assignment::PartitionAssignment {
                    instance_id: INSTANCE.to_string(),
                    org_id: ORG.to_string(),
                    topic: topic.clone(),
                    partition: 0,
                    leader_node_id: "other-node".to_string(),
                    replicas: vec!["other-node".to_string()],
                    isr: vec!["other-node".to_string()],
                    leader_epoch: 1,
                    updated_at_ms: 0,
                    topic_generation: 1,
                    epoch_slots: Default::default(),
                },
            )
            .collect())
    }
}

/// One route of a test bridge.
pub struct RouteSpec {
    pub direction: RouteDirection,
    pub topic: &'static str,
    pub mapping: Value,
    pub on_reject: Value,
    /// `Some(0)` by default: the group starts at the beginning of the topic,
    /// as the older tests expect. A test of the start of a new route sets it.
    pub created_at_ms: Option<i64>,
}

impl RouteSpec {
    pub fn out(topic: &'static str) -> Self {
        Self {
            direction: RouteDirection::Out,
            topic,
            mapping: Value::Null,
            on_reject: Value::Null,
            created_at_ms: Some(0),
        }
    }
    pub fn inbound(topic: &'static str) -> Self {
        Self {
            direction: RouteDirection::In,
            topic,
            mapping: Value::Null,
            on_reject: Value::Null,
            created_at_ms: Some(0),
        }
    }
}

pub struct Fixture {
    pub _dir: tempfile::TempDir,
    pub svc: Arc<BusService>,
    pub db: DbPool,
    pub row: DbBusBridge,
    pub routes: Vec<BridgeRoute>,
    pub driver: Arc<MockDriver>,
    pub factory: Arc<MockFactory>,
    pub clock: Arc<ManualClock>,
    pub roles: Option<Arc<Roles>>,
}

pub fn fast_timings() -> PumpTimings {
    PumpTimings {
        idle: Duration::from_millis(15),
        fetch_wait_ms: 0,
        fetch_poll: Duration::from_millis(10),
        receive_wait: Duration::from_millis(10),
        led_refresh: Duration::from_millis(15),
        paused: Duration::from_millis(15),
        backoff_divisor: 200,
    }
}

pub fn fast_supervisor_config() -> SupervisorConfig {
    SupervisorConfig {
        tick: Duration::from_millis(20),
        status_every: Duration::from_millis(20),
        sample_every: Duration::from_millis(20),
        stable_role: Duration::from_millis(60),
        timings: fast_timings(),
        replication_required: Some(false),
        wait_warn_after: Duration::from_secs(300),
        orphan_grace: Duration::from_millis(150),
        secret_wait: Duration::from_secs(300),
    }
}

impl Fixture {
    /// `topics`: `(name, partitions)`. The bridge is created, enabled, and its
    /// environment is the node's own.
    pub fn new(topic_list: &[(&str, u32)], routes: Vec<RouteSpec>, with_roles: bool) -> Self {
        let dir = tempfile::tempdir().expect("temp dir");
        let db = crate::db::init(std::path::Path::new(":memory:")).expect("db");
        crate::db::repository::bus_test_support::create_bus_tables(&db).expect("bus tables");
        let local = {
            let conn = rusqlite::Connection::open_in_memory().expect("local db");
            crate::bus::db::migrate(&conn).expect("migrate local db");
            Arc::new(crate::db::Db::from_connection(conn))
        };
        let svc = Arc::new(
            BusService::new(BusInitConfig {
                instance_id: BusInstanceId::parse(INSTANCE).expect("instance id"),
                bus_dir: dir.path().join("bus"),
                db: db.clone(),
                local_db: local,
                authorizer: Arc::new(AllowAll),
                retention_interval: None,
                dedup_expected_rate_per_sec: 10_000,
                partition_handle_lru: None,
                publish_ack_timeout: DEFAULT_PUBLISH_ACK_TIMEOUT,
                settings_cipher: Some(Arc::new(crate::crypto::SettingsCipher::new(&[7u8; 32]))),
            })
            .expect("bus service"),
        );
        let roles = with_roles.then(|| {
            let roles = Roles::leader();
            svc.set_replication(roles.clone());
            roles
        });
        let admin = admin_ctx();
        for (name, partitions) in topic_list {
            svc.create_topic(
                &admin,
                name,
                TopicOptions {
                    partitions: Some(*partitions),
                    max_delivery_attempts: Some(2),
                    retry_backoff_ms: Some(100),
                    ..Default::default()
                },
            )
            .expect("topic");
            if with_roles {
                for p in 0..*partitions {
                    svc.local_partition(&admin, name, p)
                        .expect("partition")
                        .open_leader_writes();
                }
                // The broker's own copies (quarantine, dead letters) go to the
                // DLQ topic; a leader opens writes on it like on any other.
                let source = svc.topic_config(ORG, name).expect("source config");
                svc.ensure_dlq_topic(&admin, name, &source)
                    .expect("dlq topic");
                let system = system_ctx();
                for p in 0..source.partitions {
                    svc.local_partition(&system, &crate::bus::dlq::dlq_topic_name(name), p)
                        .expect("dlq partition")
                        .open_leader_writes();
                }
            }
        }

        let routes: Vec<BridgeRoute> = routes
            .into_iter()
            .map(|r| BridgeRoute {
                route_id: uuid::Uuid::new_v4().to_string(),
                direction: r.direction,
                topic: r.topic.to_string(),
                enabled: true,
                external: json!({}),
                mapping: r.mapping,
                loop_guard: Value::Null,
                on_reject: r.on_reject,
                created_at_ms: r.created_at_ms,
            })
            .collect();
        let config = BridgeConfig {
            name: "test-bridge".to_string(),
            kind: BridgeKind::Mqtt,
            environment: svc.node_environment().as_str().to_string(),
            endpoint: json!({"hosts": ["10.0.0.7"], "port": 1883})
                .as_object()
                .unwrap()
                .clone(),
            tls: Default::default(),
            auth: Default::default(),
            limits: None,
            routes: routes.clone(),
        };
        let actor = Actor {
            user_id: Some("admin-1"),
            node_id: Some("node-test"),
        };
        let created =
            store::create_bridge(&db, INSTANCE, ORG, &config, actor, &[]).expect("bridge");
        let row = store::set_enabled(&db, INSTANCE, ORG, &created.bridge_id, true, actor)
            .expect("enable");
        let driver = MockDriver::new();
        let factory = MockFactory::new(driver.clone());
        Self {
            _dir: dir,
            svc,
            db,
            row,
            routes,
            driver,
            factory,
            clock: Arc::new(ManualClock::default()),
            roles,
        }
    }

    pub fn key_uid(&self) -> &str {
        &self.row.key_uid
    }

    pub fn bridge_ctx(&self) -> BusCallContext {
        BusCallContext {
            instance_id: BusInstanceId::parse(INSTANCE).unwrap(),
            org_id: ORG.to_string(),
            actor: Some(self.row.key_uid.clone()),
            actor_kind: ActorKind::ApiKey,
            correlation_id: None,
            origin: BRIDGE_ORIGIN.to_string(),
        }
    }

    pub fn connection(&self) -> Arc<SharedConnection> {
        SharedConnection::new(
            self.factory.clone(),
            DriverSpec {
                kind: BridgeKind::Mqtt,
                instance_id: self.row.instance_id.clone(),
                bridge_id: self.row.bridge_id.clone(),
                endpoint: Default::default(),
                auth: Default::default(),
                limits: Default::default(),
                tls: None,
                secrets: Default::default(),
                addresses: Vec::new(),
                env: NodeEnvironment::Prod,
                cursor: None,
            },
            vec![("10.0.0.7".to_string(), 1883)],
            NodeEnvironment::Prod,
            self.clock.clone(),
        )
    }

    /// The environment of an environment-sensitive part of the setup.
    pub fn pump_env(&self, route_index: usize, conn: Arc<SharedConnection>) -> PumpEnv {
        let route = &self.routes[route_index];
        PumpEnv {
            svc: self.svc.clone(),
            conn,
            clock: self.clock.clone(),
            cancel: tokio_util::sync::CancellationToken::new(),
            stats: PumpStats::new(crate::bus::now_ms()),
            timings: fast_timings(),
            ctx: self.bridge_ctx(),
            identity: WireIdentity::new(INSTANCE, &self.row.bridge_id),
            bridge_id: self.row.bridge_id.clone(),
            bridge_name: self.row.name.clone(),
            route: RouteRuntime {
                created_at_ms: Some(0),
                route_id: route.route_id.clone(),
                topic: route.topic.clone(),
                external: route.external.clone(),
                mapping: RouteMapping::parse(&route.mapping, &route.loop_guard, &route.on_reject)
                    .expect("mapping"),
                journal: None,
            },
            limits: PumpLimits::default(),
        }
    }

    pub fn supervisor(&self) -> Arc<BridgeSupervisor> {
        self.supervisor_with(fast_supervisor_config())
    }

    pub fn supervisor_with(&self, config: SupervisorConfig) -> Arc<BridgeSupervisor> {
        BridgeSupervisor::new(
            self.svc.clone(),
            self.factory.clone(),
            Some(Arc::new(crate::crypto::SettingsCipher::new(&[7u8; 32]))),
            self.clock.clone(),
            config,
        )
    }

    /// Writes `n` records `m0..` to `topic` as an ordinary user. A key keeps a
    /// record on one partition; `partition` pins it.
    pub fn publish(&self, topic: &str, partition: Option<u32>, payloads: &[&str]) {
        self.publish_at(topic, partition, payloads, crate::bus::now_ms());
    }

    /// `publish` with the records stamped `timestamp_ms`: a test of where a
    /// new route starts places its records in time without waiting.
    pub fn publish_at(
        &self,
        topic: &str,
        partition: Option<u32>,
        payloads: &[&str],
        timestamp_ms: i64,
    ) {
        let records = payloads
            .iter()
            .map(|p| PublishRecord {
                key: None,
                headers: Vec::new(),
                payload: Bytes::from(p.to_string()),
                timestamp_ms,
                schema_id: 0,
                seq: None,
            })
            .collect();
        sync(|| {
            self.svc
                .publish(
                    &admin_ctx(),
                    topic,
                    PublishBatch {
                        partition,
                        producer: None,
                        records,
                    },
                )
                .expect("publish")
        });
    }

    /// `publish` of records the test built itself (a key, headers).
    pub fn publish_records(
        &self,
        topic: &str,
        partition: Option<u32>,
        records: Vec<PublishRecord>,
    ) {
        sync(|| {
            self.svc
                .publish(
                    &admin_ctx(),
                    topic,
                    PublishBatch {
                        partition,
                        producer: None,
                        records,
                    },
                )
                .expect("publish")
        });
    }

    pub fn committed(&self, route_index: usize, topic: &str, partition: u32) -> u64 {
        let group = super::pump::out_group(self.key_uid(), &self.routes[route_index].route_id);
        let handle = sync(|| {
            self.svc
                .open_consumer(
                    &self.bridge_ctx(),
                    &group,
                    &[topic.to_string()],
                    crate::bus::ConsumerConfig {
                        commit_mode: crate::bus::groups::CommitMode::Explicit,
                    },
                )
                .expect("open consumer")
        });
        handle
            .committed_offset(topic, partition)
            .expect("committed")
    }

    /// Everything of a topic as `(partition, offset, payload)` for assertions
    /// on what a bridge wrote.
    pub fn read_all(&self, topic: &str) -> Vec<(u32, u64, String, Vec<(String, String)>)> {
        let Some(cfg) = topics::get_topic(&self.db, INSTANCE, ORG, topic).unwrap() else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for p in 0..cfg.partitions {
            let peek = sync(|| {
                self.svc
                    .peek(&admin_ctx(), topic, p, 0, 1000, 8 * 1024 * 1024)
                    .expect("peek")
            });
            for r in peek.records {
                out.push((
                    p,
                    r.offset,
                    String::from_utf8_lossy(&r.payload).into_owned(),
                    r.headers
                        .iter()
                        .map(|(k, v)| {
                            (
                                String::from_utf8_lossy(k).into_owned(),
                                String::from_utf8_lossy(v).into_owned(),
                            )
                        })
                        .collect(),
                ));
            }
        }
        out
    }
}

/// Tests that register a supervisor in the process-wide registry (or call
/// `purge_org`, which reaches it) hold this, so they cannot stop each other's.
pub fn registry_guard() -> parking_lot::MutexGuard<'static, ()> {
    static LOCK: parking_lot::Mutex<()> = parking_lot::Mutex::new(());
    LOCK.lock()
}

/// Runs a blocking engine call from a test body that may be on an async worker.
pub fn sync<R>(f: impl FnOnce() -> R) -> R {
    if tokio::runtime::Handle::try_current().is_ok() {
        tokio::task::block_in_place(f)
    } else {
        f()
    }
}

pub fn system_ctx() -> BusCallContext {
    BusCallContext {
        actor: Some(crate::services::bus_authorizer::SYSTEM_ACTOR.to_string()),
        actor_kind: ActorKind::System,
        ..admin_ctx()
    }
}

pub fn admin_ctx() -> BusCallContext {
    BusCallContext {
        instance_id: BusInstanceId::parse(INSTANCE).unwrap(),
        org_id: ORG.to_string(),
        actor: Some("tester".to_string()),
        actor_kind: ActorKind::User,
        correlation_id: Some("corr-test".to_string()),
        origin: "test".to_string(),
    }
}

/// Polls `check` every few milliseconds until it holds or `within` passes.
pub async fn eventually(within: Duration, mut check: impl FnMut() -> bool) -> bool {
    let deadline = tokio::time::Instant::now() + within;
    loop {
        if check() {
            return true;
        }
        if tokio::time::Instant::now() >= deadline {
            return false;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}
