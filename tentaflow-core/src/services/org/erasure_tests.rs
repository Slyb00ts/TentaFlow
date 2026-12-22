// =============================================================================
// File: services/org/erasure_tests.rs - topics and organizations deleted on a
//       mesh of two nodes
// =============================================================================
// A node here is what a process has: a core database, a data directory and a
// TentaBus engine on it. The mesh is a replay of the operations one node
// recorded on the database of the other, at the moment the test wants them to
// arrive. Writes of topics go to the ledger directly, which no test has one per
// node of, so `create_topic` and `delete_topic` keep theirs (`topic_writes`).
// Both nodes host the same instance, and the registry of running instances is one
// per process, so only one node at a time is registered (`start`); the other one
// is off, or its engine is called directly. What has to happen between two steps
// happens in a hook (`topics::test_hooks`); one that panics is the process ending
// there.
// =============================================================================

use super::*;

use std::path::Path;

use crate::bus::instance::BusInstanceId;
use crate::bus::{
    BusAction, BusAuthorizer, BusCallContext, BusInitConfig, BusService, BusServiceError,
    ConsumerConfig, PublishBatch, PublishRecord,
};
use crate::db::repository;
use crate::dispatch::run_sync_handler;
use crate::services::org::{
    confirm_database_cleared, create_organization, delete_organization, get_organization,
    DEFAULT_ORG_ID,
};
use crate::sync::core_capture::CoreWriteCapture;
use crate::sync::ledger::{
    ActionType, BaselineEpoch, HybridLogicalTimestamp, OperationId, PartitionId, SyncLedgerError,
    SyncOperation, SyncOperationBody,
};
use crate::sync::runtime::SqlWriteAction;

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

/// An instance id no other test registers.
fn unique_instance() -> BusInstanceId {
    let hex = uuid::Uuid::new_v4().simple().to_string();
    BusInstanceId::parse(&format!("tentabus-{}", &hex[..8])).unwrap()
}

/// What stays of a node while it is off.
struct Node {
    dir: tempfile::TempDir,
    pool: DbPool,
    instance: BusInstanceId,
    topic_writes: std::sync::Mutex<Vec<CoreWriteCapture>>,
}

/// A node that runs; dropping it is the process ending.
struct Running<'a> {
    node: &'a Node,
    bus: Arc<BusService>,
}

impl Drop for Running<'_> {
    fn drop(&mut self) {
        crate::bus::stop_instance(&self.node.instance);
    }
}

impl Node {
    fn new(instance: &BusInstanceId) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let pool = crate::db::init(&dir.path().join("node.db")).unwrap();
        pool.write()
            .unwrap()
            .execute(
                "INSERT INTO addons (addon_id, package_id, name, version, display_name) \
                 VALUES (?1, 'tentabus', ?1, '0.0.0', ?1)",
                [instance.as_str()],
            )
            .unwrap();
        Self {
            dir,
            pool,
            instance: instance.clone(),
            topic_writes: Default::default(),
        }
    }

    fn config(&self) -> BusInitConfig {
        let local = rusqlite::Connection::open(self.dir.path().join("tentabus.db")).unwrap();
        crate::bus::db::migrate(&local).unwrap();
        BusInitConfig {
            instance_id: self.instance.clone(),
            bus_dir: self.bus_dir(),
            db: self.pool.clone(),
            local_db: Arc::new(crate::db::Db::from_connection(local)),
            authorizer: Arc::new(AllowAll),
            retention_interval: None,
            dedup_expected_rate_per_sec: 1_000,
            partition_handle_lru: None,
            publish_ack_timeout: Duration::from_secs(5),
            settings_cipher: Some(Arc::new(SettingsCipher::new(&[7u8; 32]))),
        }
    }

    /// The engine, known to this test only.
    fn engine(&self) -> BusService {
        BusService::new(self.config()).unwrap()
    }

    /// The engine, known to the whole process as a started node's is.
    fn start(&self) -> Running<'_> {
        assert!(
            crate::bus::instance(&self.instance).is_none(),
            "the other node still runs"
        );
        Running {
            node: self,
            bus: crate::bus::init_instance(self.config()).unwrap(),
        }
    }

    fn bus_dir(&self) -> PathBuf {
        self.dir.path().join("log")
    }

    fn topic_dir(&self, org: &str, topic: &str) -> PathBuf {
        crate::bus::topics::topic_dir(&self.bus_dir(), org, topic)
    }

    fn eraser(&self) -> Eraser {
        Eraser::new(
            self.pool.clone(),
            Some(Arc::new(SettingsCipher::new(&[7u8; 32]))),
            self.dir.path().to_path_buf(),
        )
    }

    fn ctx(&self, org: &str) -> BusCallContext {
        BusCallContext {
            instance_id: self.instance.clone(),
            org_id: org.to_string(),
            actor: Some("test-actor".to_string()),
            actor_kind: crate::auth::actor::ActorKind::User,
            correlation_id: None,
            origin: "test".to_string(),
        }
    }

    fn create_topic(
        &self,
        bus: &BusService,
        org: &str,
        topic: &str,
    ) -> crate::bus::topics::TopicConfig {
        let created = bus
            .create_topic(
                &self.ctx(org),
                topic,
                crate::bus::topics::TopicOptions {
                    partitions: Some(1),
                    ..Default::default()
                },
            )
            .unwrap();
        self.note_topic_write(org, topic, SqlWriteAction::Insert);
        created
    }

    fn delete_topic(&self, bus: &BusService, org: &str, topic: &str) {
        self.note_topic_write(org, topic, SqlWriteAction::Delete);
        bus.delete_topic(&self.ctx(org), topic, None).unwrap();
    }

    fn note_topic_write(&self, org: &str, topic: &str, action: SqlWriteAction) {
        let row = repository::bus_topic_get(&self.pool, self.instance.as_str(), org, topic)
            .unwrap()
            .expect("the topic exists");
        self.topic_writes
            .lock()
            .unwrap()
            .push(repository::bus_topic_write_capture(&row, action).unwrap());
    }

    fn publish(
        &self,
        bus: &BusService,
        org: &str,
        topic: &str,
        text: &str,
    ) -> Result<(), BusServiceError> {
        let batch = PublishBatch {
            partition: None,
            producer: None,
            records: vec![PublishRecord {
                key: None,
                headers: vec![],
                payload: bytes::Bytes::from(text.to_string()),
                timestamp_ms: crate::bus::now_ms(),
                schema_id: 0,
                seq: None,
            }],
        };
        run_sync_handler(|| bus.publish(&self.ctx(org), topic, batch)).map(|_| ())
    }

    /// The messages of the one partition of `topic`, oldest first.
    fn messages(&self, bus: &BusService, org: &str, topic: &str) -> Vec<String> {
        bus.peek(&self.ctx(org), topic, 0, 0, 100, 1 << 20)
            .unwrap()
            .records
            .iter()
            .map(|record| String::from_utf8_lossy(&record.payload).into_owned())
            .collect()
    }

    fn generation(&self, org: &str, topic: &str) -> u64 {
        repository::bus_topic_get(&self.pool, self.instance.as_str(), org, topic)
            .unwrap()
            .expect("the topic exists")
            .generation
    }

    fn marks(&self) -> Vec<erasures::TopicErasure> {
        erasures::topic_erasures_due(&self.pool, self.instance.as_str(), i64::MAX).unwrap()
    }

    fn erasure(&self, org: &str) -> Option<OrgErasure> {
        erasures::org_erasure_get(&self.pool, org).unwrap()
    }

    fn status(&self, org: &str) -> String {
        get_organization(&self.pool, org).unwrap().unwrap().status
    }

    fn audit(&self, action: &str, resource: &str) -> Vec<(Option<String>, String)> {
        self.pool
            .read()
            .unwrap()
            .prepare(
                "SELECT user_id, details FROM audit_log WHERE action = ?1 AND resource = ?2 \
                 ORDER BY rowid",
            )
            .unwrap()
            .query_map([action, resource], |r| {
                Ok((
                    r.get(0)?,
                    r.get::<_, Option<String>>(1)?.unwrap_or_default(),
                ))
            })
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap()
    }
}

/// The operations one node recorded, for the other to apply.
fn operations_of(node: &Node) -> Vec<SyncOperation> {
    let conn = node.pool.read().unwrap();
    let ids: Vec<String> = conn
        .prepare(
            "SELECT capture_id FROM __tentaflow_core_sync_captures ORDER BY created_at_ms, rowid",
        )
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap();
    let mut captures: Vec<CoreWriteCapture> = ids
        .iter()
        .map(|id| {
            crate::sync::core_capture::load_core_write_capture(&conn, id)
                .unwrap()
                .unwrap()
        })
        .collect();
    captures.extend(node.topic_writes.lock().unwrap().iter().cloned());
    captures.sort_by_key(|capture| (capture.hlc.wall_time_ms, capture.hlc.logical));
    captures
        .iter()
        .map(|capture| SyncOperation {
            op_id: OperationId::from_hash([9; 32]),
            operation_hash: [9; 32],
            body: SyncOperationBody {
                org_id: capture.org_id.clone(),
                partition_id: PartitionId::new("core/org/test/erasure").unwrap(),
                node_seq: 1,
                addon_id: crate::sync::core_registry::CORE_SYNC_ADDON_ID.to_string(),
                resource_type: capture.resource_type.clone(),
                resource_id: capture.resource_id.clone(),
                table_name: capture.table_name.clone(),
                primary_key: capture.primary_key.clone(),
                action: match capture.action {
                    SqlWriteAction::Insert => ActionType::Insert,
                    SqlWriteAction::Update => ActionType::Update,
                    SqlWriteAction::Delete => ActionType::Delete,
                },
                changed_fields: capture.changed_fields.clone(),
                before_hash: None,
                after_hash: None,
                actor_user_id: String::new(),
                actor_device_id: "peer".to_string(),
                actor_node_id: "peer".to_string(),
                hlc_timestamp: HybridLogicalTimestamp {
                    wall_time_ms: capture.hlc.wall_time_ms,
                    logical: capture.hlc.logical,
                    node_id: "peer".to_string(),
                },
                epoch: BaselineEpoch::default(),
                environment: crate::sync::ledger::NodeEnvironment::default(),
                prev_node_hash: None,
                payload_hash: [0; 32],
                acl_snapshot_hash: [0; 32],
                policy_epoch: 0,
                encryption_info: None,
            },
            signature: Vec::new(),
        })
        .collect()
}

/// An operation whose row it refers to is not here yet waits for the next round,
/// as in the inbox of a node.
fn apply(operations: &[SyncOperation], to: &Node) {
    let mut waiting: Vec<&SyncOperation> = operations.iter().collect();
    while !waiting.is_empty() {
        let before = waiting.len();
        waiting.retain(|operation| {
            match crate::sync::core_materializer::apply_core_operation(&to.pool, operation) {
                Ok(_) => false,
                Err(SyncLedgerError::DeferredOrdering(_)) => true,
                Err(e) => panic!(
                    "{} {:?} {}: {e:?}",
                    operation.body.resource_type, operation.body.action, operation.body.resource_id
                ),
            }
        });
        assert!(waiting.len() < before, "these never apply: {waiting:?}");
    }
}

/// Everything `from` recorded reaches `to`: again what it already has, which is
/// what a node that was off gets too.
fn deliver(from: &Node, to: &Node) {
    apply(&operations_of(from), to);
}

/// An organization with an id of this test's own, on one node.
fn insert_org(node: &Node, org: &str, name: &str) {
    node.pool
        .write()
        .unwrap()
        .execute(
            "INSERT INTO organizations (org_id, name, slug, status, created_at) \
             VALUES (?1, ?2, ?1, 'active', '2026-01-01T00:00:00Z')",
            [org, name],
        )
        .unwrap();
}

fn user(node: &Node) -> String {
    repository::create_user_account(
        &node.pool,
        "erasure-admin",
        "hash",
        "Admin",
        "a@example.test",
    )
    .unwrap()
}

/// Two nodes that know the organization.
fn two_nodes_with_org() -> (Node, Node, String) {
    let instance = unique_instance();
    let (a, b) = (Node::new(&instance), Node::new(&instance));
    let org = create_organization(&a.pool, "Oddział", "oddzial", None, None, None, None)
        .unwrap()
        .org_id;
    deliver(&a, &b);
    (a, b, org)
}

/// A journal file as the SQLite journal of a bridge leaves it: rows by
/// organization.
fn write_journal(node: &Node, file: &str, rows: &[(&str, usize)]) -> PathBuf {
    let dir = node.dir.path().join("bus-log");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(format!("{file}.db"));
    let conn = rusqlite::Connection::open(&path).unwrap();
    conn.execute_batch("CREATE TABLE message_log (org_id TEXT NOT NULL, payload TEXT NOT NULL)")
        .unwrap();
    for (org, count) in rows {
        for n in 0..*count {
            conn.execute(
                "INSERT INTO message_log VALUES (?1, ?2)",
                rusqlite::params![org, format!("secret {n} of {org}")],
            )
            .unwrap();
        }
    }
    path
}

fn journal_rows(path: &Path, org: &str) -> i64 {
    rusqlite::Connection::open(path)
        .unwrap()
        .query_row(
            "SELECT COUNT(*) FROM message_log WHERE org_id = ?1",
            [org],
            |r| r.get(0),
        )
        .unwrap()
}

/// One statistics row of `topic` in the file of this process.
fn count_traffic(instance: &str, org: &str, topic: &str) {
    traffic::service::install_test_store();
    traffic::recorder()
        .cell(
            traffic::recorder::TrafficKind::Publish,
            instance,
            org,
            topic,
        )
        .record_call(1, 10, Some(100), false);
    let taken = traffic::recorder().take_where(|key| key.org_id == org);
    traffic::service::store()
        .unwrap()
        .dump(&taken, crate::bus::now_ms() / 60_000 * 60_000)
        .unwrap();
}

fn traffic_rows(org: &str) -> u64 {
    traffic::service::store().unwrap().org_rows(org).unwrap()
}

// =============================================================================
// Topics
// =============================================================================

#[test]
fn a_deleted_topic_goes_from_every_node_without_a_restart() {
    let (a, b, org) = two_nodes_with_org();
    let (bus_a, bus_b) = (a.engine(), b.engine());
    a.create_topic(&bus_a, &org, "orders.created");
    a.create_topic(&bus_a, &org, "orders.kept");
    deliver(&a, &b);
    for (node, bus) in [(&a, &bus_a), (&b, &bus_b)] {
        for topic in ["orders.created", "orders.kept"] {
            node.publish(bus, &org, topic, "one").unwrap();
        }
    }
    let reader = bus_b
        .open_consumer(
            &b.ctx(&org),
            "lab",
            &["orders.created".to_string()],
            ConsumerConfig {
                commit_mode: crate::bus::groups::CommitMode::Explicit,
            },
        )
        .unwrap();
    assert_eq!(reader.fetch(1 << 20, 0).unwrap().records.len(), 1);

    let row = repository::bus_topic_get(&a.pool, a.instance.as_str(), &org, "orders.created")
        .unwrap()
        .unwrap();
    a.delete_topic(&bus_a, &org, "orders.created");
    assert!(!a.topic_dir(&org, "orders.created").exists());
    deliver(&a, &b);
    let now = crate::bus::now_ms();
    let left = bus_b.erase_deleted_topics(now);
    assert_eq!(left.len(), 1, "its rows in the shared statistics are next");

    assert!(!b.topic_dir(&org, "orders.created").exists());
    assert!(
        matches!(
            reader.fetch(1 << 20, 0),
            Err(BusServiceError::TopicNotFound { .. })
        ),
        "the reader is told the topic is gone"
    );
    assert!(
        repository::bus_group_list(bus_b.local_db(), &org)
            .unwrap()
            .is_empty(),
        "its consumer group goes with it"
    );
    assert_eq!(b.audit("bus.topic.data_removed", "orders.created").len(), 1);

    assert_eq!(b.messages(&bus_b, &org, "orders.kept"), ["one"]);
    assert_eq!(a.messages(&bus_a, &org, "orders.kept"), ["one"]);

    topics::finish_topic(&b.pool, b.instance.as_str(), &left[0].mark).unwrap();
    assert!(b.marks().is_empty());
    deliver(&a, &b);
    assert!(bus_b.erase_deleted_topics(now).is_empty(), "once is enough");

    // Had A stopped before it told anybody, its worker would.
    erasures::topic_erasure_announce_tx(&a.pool.write().unwrap(), &row).unwrap();
    assert!(a.marks()[0].announce_json.is_some());
    bus_a.erase_deleted_topics(now);
    assert!(a.marks()[0].announce_json.is_none());
}

#[test]
fn a_topic_created_again_while_a_node_was_off_drops_the_old_data_and_keeps_the_new() {
    let (a, b, org) = two_nodes_with_org();
    let bus_a = a.engine();
    a.create_topic(&bus_a, &org, "orders.created");
    deliver(&a, &b);
    {
        let bus_b = b.engine();
        b.publish(&bus_b, &org, "orders.created", "old").unwrap();
        bus_b.shutdown();
    }
    // B is off: deleted and created again, all of it arrives at once.
    let first = a.generation(&org, "orders.created");
    a.delete_topic(&bus_a, &org, "orders.created");
    a.create_topic(&bus_a, &org, "orders.created");
    let second = a.generation(&org, "orders.created");
    assert!(second > first);
    deliver(&a, &b);

    let bus_b = b.engine();
    // Written before the worker had its turn: it must tell the two apart.
    b.publish(&bus_b, &org, "orders.created", "new").unwrap();
    assert_eq!(b.messages(&bus_b, &org, "orders.created"), ["new"]);
    let left = bus_b.erase_deleted_topics(crate::bus::now_ms());
    assert_eq!(b.messages(&bus_b, &org, "orders.created"), ["new"]);
    assert_eq!(left.len(), 1);
    assert_eq!(
        left[0].before_ms,
        Some((second >> 16) as i64),
        "only statistics from before the new topic go"
    );
    topics::finish_topic(&b.pool, b.instance.as_str(), &left[0].mark).unwrap();

    // The same operations again, and a mark that is late on top.
    deliver(&a, &b);
    erasures::topic_erasure_mark_tx(
        &b.pool.write().unwrap(),
        b.instance.as_str(),
        &org,
        "orders.created",
        first,
        crate::bus::now_ms(),
    )
    .unwrap();
    bus_b.erase_deleted_topics(crate::bus::now_ms());
    assert_eq!(b.messages(&bus_b, &org, "orders.created"), ["new"]);
    assert_eq!(b.generation(&org, "orders.created"), second);
}

#[test]
fn the_old_log_of_a_topic_created_again_goes_although_nobody_uses_the_new_one() {
    let (a, b, org) = two_nodes_with_org();
    let bus_a = a.engine();
    a.create_topic(&bus_a, &org, "orders.created");
    deliver(&a, &b);
    let bus_b = b.engine();
    b.publish(&bus_b, &org, "orders.created", "old").unwrap();
    let log = b.topic_dir(&org, "orders.created");
    let bytes = |dir: &Path| crate::bus::topics::org_log_on_disk(dir, &org).bytes;
    assert!(bytes(&b.bus_dir()) > 0);

    a.delete_topic(&bus_a, &org, "orders.created");
    a.create_topic(&bus_a, &org, "orders.created");
    deliver(&a, &b);
    bus_b.erase_deleted_topics(crate::bus::now_ms());
    assert_eq!(bytes(&b.bus_dir()), 0, "{}", log.display());
    assert!(b.messages(&bus_b, &org, "orders.created").is_empty());
}

/// A core database that was restored, or has not caught up yet, lists no topic
/// either: at a start a log goes only with a recorded delete of its incarnation.
#[test]
fn a_start_leaves_a_log_no_recorded_delete_is_about() {
    let node = Node::new(&unique_instance());
    let org = create_organization(&node.pool, "Szpital", "szpital", None, None, None, None)
        .unwrap()
        .org_id;
    let topics = ["orders.deleted", "orders.later", "orders.unknown"];
    let generations: Vec<u64> = {
        let bus = node.engine();
        for topic in topics {
            node.create_topic(&bus, &org, topic);
            node.publish(&bus, &org, topic, "one").unwrap();
        }
        bus.shutdown();
        topics.map(|topic| node.generation(&org, topic)).to_vec()
    };
    {
        let conn = node.pool.write().unwrap();
        conn.execute("DELETE FROM bus_topics WHERE org_id = ?1", [&org])
            .unwrap();
        // What every topic written on a mesh leaves, deleted or not.
        for topic in topics {
            conn.execute(
                "INSERT INTO core_resource_versions \
                 (resource_type, resource_id, hlc_wall, hlc_logical, hlc_node) \
                 VALUES ('core.bus_topic', ?1, ?2, 0, 'n') \
                 ON CONFLICT(resource_type, resource_id) DO UPDATE SET hlc_wall = excluded.hlc_wall",
                rusqlite::params![
                    crate::sync::resource_id::composite_resource_id(&[
                        node.instance.as_str(),
                        &org,
                        topic
                    ]),
                    crate::bus::now_ms() + 1_000
                ],
            )
            .unwrap();
        }
        // The second log is of an incarnation made after the recorded delete.
        for (topic, deleted) in [
            ("orders.deleted", generations[0]),
            ("orders.later", generations[1] - 1),
        ] {
            crate::sync::core_materializer::record_bus_topic_tombstone(
                &conn,
                node.instance.as_str(),
                &org,
                topic,
                deleted,
                crate::bus::now_ms(),
            )
            .unwrap();
        }
    }
    let bus = node.engine();
    let held = || topics.map(|topic| node.topic_dir(&org, topic).exists());
    assert_eq!(held(), [false, true, true]);
    bus.erase_deleted_topics(crate::bus::now_ms());
    assert_eq!(held(), [false, true, true], "nor does the worker");
}

#[tokio::test(flavor = "multi_thread")]
async fn the_worker_finishes_a_deleted_topic_after_a_restart() {
    let (a, b, org) = two_nodes_with_org();
    let bus_a = a.engine();
    a.create_topic(&bus_a, &org, "orders.created");
    deliver(&a, &b);
    {
        let running = b.start();
        b.publish(&running.bus, &org, "orders.created", "one")
            .unwrap();
    }
    count_traffic(b.instance.as_str(), &org, "orders.created");
    count_traffic(b.instance.as_str(), &org, "orders.kept");
    a.delete_topic(&bus_a, &org, "orders.created");
    deliver(&a, &b);
    assert!(b.topic_dir(&org, "orders.created").exists());

    let _running = b.start();
    b.eraser().round(crate::bus::now_ms()).await;
    assert!(!b.topic_dir(&org, "orders.created").exists());
    assert!(b.marks().is_empty());
    assert_eq!(
        traffic_rows(&org),
        1,
        "only the row of the deleted topic goes"
    );
}

/// Between the log and the statistics of the deleted topic there is time for a
/// new one: what is counted for it stays.
#[test]
fn a_topic_made_again_before_the_statistics_go_keeps_its_own() {
    let node = Arc::new(Node::new(&unique_instance()));
    let org = create_organization(&node.pool, "Szpital", "szpital", None, None, None, None)
        .unwrap()
        .org_id;
    let running = node.start();
    node.create_topic(&running.bus, &org, "orders.created");
    node.publish(&running.bus, &org, "orders.created", "one")
        .unwrap();
    node.delete_topic(&running.bus, &org, "orders.created");
    {
        let (node, bus, org) = (node.clone(), running.bus.clone(), org.clone());
        topics::test_hooks::at(
            "topic_log_erased",
            &org.clone(),
            "orders.created",
            move || {
                node.create_topic(&bus, &org, "orders.created");
                count_traffic(node.instance.as_str(), &org, "orders.created");
            },
        );
    }
    let left = running.bus.erase_deleted_topics(crate::bus::now_ms());
    assert!(traffic_rows(&org) >= 1);
    // The shared history is cleared by a later step, which asks again as well.
    assert_eq!(left.len(), 1);
    let rows = topics::statistics_left(&node.pool, node.instance.as_str(), &left[0])
        .unwrap()
        .unwrap();
    assert!(rows.before_ms.is_some());
}

/// A placement of the one partition of `topic`.
fn place(node: &Node, org: &str, topic: &str) {
    repository::bus_assignment_upsert(
        &node.pool,
        &repository::DbBusPartitionAssignment {
            instance_id: node.instance.to_string(),
            org_id: org.to_string(),
            topic: topic.to_string(),
            partition: 0,
            leader_node_id: "node-a".to_string(),
            replicas: vec!["node-a".to_string()],
            isr: vec!["node-a".to_string()],
            leader_epoch: 1,
            environment: "prod".to_string(),
            updated_at_ms: crate::bus::now_ms(),
            topic_generation: node.generation(org, topic),
            epoch_slots: Default::default(),
        },
    )
    .unwrap();
}

fn placements(node: &Node, org: &str, topic: &str) -> Vec<u64> {
    repository::bus_assignment_list_for_topic(&node.pool, node.instance.as_str(), org, topic)
        .unwrap()
        .iter()
        .map(|placement| placement.topic_generation)
        .collect()
}

/// A topic with a message, a reader that has read it, a placement and a
/// dead-letter topic.
fn topic_in_use(node: &Node, bus: &BusService, org: &str, topic: &str, text: &str) {
    let source = node.create_topic(bus, org, topic);
    node.publish(bus, org, topic, text).unwrap();
    bus.ensure_dlq_topic(&node.ctx(org), topic, &source)
        .unwrap();
    for name in [topic.to_string(), crate::bus::dlq::dlq_topic_name(topic)] {
        place(node, org, &name);
    }
    let reader = bus
        .open_consumer(
            &node.ctx(org),
            "lab",
            &[topic.to_string()],
            ConsumerConfig {
                commit_mode: crate::bus::groups::CommitMode::Explicit,
            },
        )
        .unwrap();
    assert_eq!(reader.fetch(1 << 20, 0).unwrap().records.len(), 1);
}

/// The topic and all that belongs to it, as `topic_in_use` left them.
fn assert_in_use(node: &Node, bus: &BusService, org: &str, topic: &str, text: &str) {
    assert_eq!(node.messages(bus, org, topic), [text]);
    assert_eq!(
        placements(node, org, topic),
        [node.generation(org, topic)],
        "its placement"
    );
    let dead_letters = crate::bus::dlq::dlq_topic_name(topic);
    assert_eq!(
        placements(node, org, &dead_letters),
        [node.generation(org, &dead_letters)],
        "its dead-letter topic"
    );
    assert_eq!(
        repository::bus_group_list(bus.local_db(), org)
            .unwrap()
            .len(),
        1,
        "its reader"
    );
}

/// The name is free as soon as the rows are gone, while the request that deleted
/// the topic still clears its data: a flow that publishes then makes the topic
/// again, and what it was acknowledged is the new topic's.
#[test]
fn a_topic_made_again_while_the_old_one_is_being_cleared_keeps_its_data() {
    let node = Arc::new(Node::new(&unique_instance()));
    let org = create_organization(&node.pool, "Szpital", "szpital", None, None, None, None)
        .unwrap()
        .org_id;
    let bus = Arc::new(node.engine());
    topic_in_use(&node, &bus, &org, "orders.created", "old");
    let first = node.generation(&org, "orders.created");
    {
        let (node, bus, org) = (node.clone(), bus.clone(), org.clone());
        topics::test_hooks::at(
            "topic_rows_deleted",
            &org.clone(),
            "orders.created",
            move || topic_in_use(&node, &bus, &org, "orders.created", "new"),
        );
    }
    node.delete_topic(&bus, &org, "orders.created");
    assert!(node.generation(&org, "orders.created") > first);
    assert_in_use(&node, &bus, &org, "orders.created", "new");
    bus.erase_deleted_topics(crate::bus::now_ms());
    assert_in_use(&node, &bus, &org, "orders.created", "new");
}

/// The answer to a request was lost and the console sends it again, after an
/// application made the topic again.
#[test]
fn a_repeated_request_does_not_delete_the_topic_made_since() {
    let node = Node::new(&unique_instance());
    let org = create_organization(&node.pool, "Szpital", "szpital", None, None, None, None)
        .unwrap()
        .org_id;
    let bus = node.engine();
    topic_in_use(&node, &bus, &org, "orders.created", "old");
    let seen = Some(node.generation(&org, "orders.created"));
    let request = || bus.delete_topic(&node.ctx(&org), "orders.created", seen);
    request().unwrap();
    topic_in_use(&node, &bus, &org, "orders.created", "new");
    assert!(matches!(
        request(),
        Err(BusServiceError::TopicCreatedAgain { name }) if name == "orders.created"
    ));
    bus.erase_deleted_topics(crate::bus::now_ms());
    assert_in_use(&node, &bus, &org, "orders.created", "new");
    // A request that does not say which one it saw works as before.
    bus.delete_topic(&node.ctx(&org), "orders.created", None)
        .unwrap();
    assert!(!node.topic_dir(&org, "orders.created").exists());
}

// =============================================================================
// Organizations
// =============================================================================

/// A row of everything a node keeps of `org`.
fn fill(node: &Node, bus: &BusService, org: &str) {
    node.create_topic(bus, org, "orders.created");
    node.publish(bus, org, "orders.created", "patient").unwrap();
    bus.open_consumer(
        &node.ctx(org),
        "lab",
        &["orders.created".to_string()],
        ConsumerConfig {
            commit_mode: crate::bus::groups::CommitMode::Explicit,
        },
    )
    .unwrap();
    count_traffic(node.instance.as_str(), org, "orders.created");
}

fn assert_clear(node: &Node, org: &str) {
    assert!(!node.bus_dir().join(org).exists(), "the log directory");
    assert!(
        repository::bus_topic_list(&node.pool, node.instance.as_str(), org)
            .unwrap()
            .is_empty(),
        "the topic rows"
    );
    assert_eq!(traffic_rows(org), 0, "the statistics");
    assert_eq!(
        crate::bus::bridge::journal::sqlite::org_journals(node.dir.path(), org)
            .unwrap()
            .rows,
        0,
        "the journals"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn an_organization_deleted_while_a_node_was_off_is_cleared_there_at_its_start() {
    let (a, b, org) = two_nodes_with_org();
    {
        let running = b.start();
        fill(&b, &running.bus, &org);
        write_journal(&b, "journal-b", &[(&org, 3)]);
    }

    let admin = user(&a);
    {
        let running = a.start();
        a.create_topic(&running.bus, &org, "orders.created");
        a.publish(&running.bus, &org, "orders.created", "one")
            .unwrap();
        assert!(delete_organization(&a.pool, &org, Some(&admin)).unwrap());
        assert!(matches!(
            a.publish(&running.bus, &org, "orders.created", "late"),
            Err(BusServiceError::OrganizationDeleted { .. })
        ));
        a.eraser().round(crate::bus::now_ms()).await;
        assert!(!a.bus_dir().join(&org).exists());
        assert!(a.erasure(&org).unwrap().done);
        let asked = a.audit("org.deleted", &org);
        assert_eq!(asked.len(), 1);
        assert_eq!(asked[0].0.as_deref(), Some(admin.as_str()));
        assert_eq!(a.audit("org.data_removed", &org).len(), 1);
    }

    let running = b.start();
    assert_eq!(
        b.messages(&running.bus, &org, "orders.created"),
        ["patient"]
    );
    deliver(&a, &b);
    assert_eq!(b.status(&org), "deleted");
    let asked = a.erasure(&org).unwrap().request;
    assert_eq!(b.erasure(&org).unwrap().request, asked, "the same request");
    // Refused from the status on, before anything is cleared, and a topic that
    // a flow would make on the way is not made.
    for topic in ["orders.created", "orders.new"] {
        assert!(matches!(
            b.publish(&running.bus, &org, topic, "late"),
            Err(BusServiceError::OrganizationDeleted { .. })
        ));
        assert!(running.bus.autocreate_topic(&b.ctx(&org), topic).is_err());
    }
    assert!(matches!(
        running.bus.create_topic(
            &b.ctx(&org),
            "orders.new",
            crate::bus::topics::TopicOptions::default()
        ),
        Err(BusServiceError::OrganizationDeleted { .. })
    ));
    assert!(running
        .bus
        .peek(&b.ctx(&org), "orders.created", 0, 0, 10, 1 << 20)
        .is_err());

    b.eraser().round(crate::bus::now_ms()).await;
    assert_clear(&b, &org);
    let account = b.erasure(&org).unwrap();
    assert!(account.done && account.finished_at_ms.is_some());
    assert_eq!(
        (
            account.removed.topics,
            account.removed.partitions,
            account.removed.groups,
            account.removed.journal_rows
        ),
        (1, 1, 1, 3)
    );
    assert!(account.removed.bytes > 0);
    assert!(b.audit("org.data_removed", &org)[0]
        .1
        .contains(&asked.request_id));

    // Nothing brings it back: not a late publish, not the same operations again.
    assert!(b
        .publish(&running.bus, &org, "orders.created", "late")
        .is_err());
    deliver(&a, &b);
    b.eraser().round(crate::bus::now_ms() + 10_000).await;
    assert_clear(&b, &org);
    assert_eq!(b.audit("org.data_removed", &org).len(), 1, "cleared once");
}

/// The rule the rest stands on: an organization is found by its id. Ids that
/// begin the same are others.
#[tokio::test(flavor = "multi_thread")]
async fn only_the_named_organization_goes() {
    let node = Node::new(&unique_instance());
    let org = format!("o{}", &uuid::Uuid::new_v4().simple().to_string()[..10]);
    let shorter = org[..org.len() - 1].to_string();
    let longer = format!("{org}-2");
    let others = [shorter.as_str(), longer.as_str()];
    insert_org(&node, &org, "Szpital");
    insert_org(&node, &shorter, "Szpital");
    insert_org(&node, &longer, "Szpital 2");

    let running = node.start();
    for id in [org.as_str(), others[0], others[1]] {
        fill(&node, &running.bus, id);
    }
    let shared = write_journal(
        &node,
        "shared",
        &[(&org, 2), (others[0], 2), (others[1], 2)],
    );
    let foreign = write_journal(&node, "foreign", &[(others[0], 1)]);
    let own = write_journal(&node, "own", &[(&org, 5)]);

    assert!(delete_organization(&node.pool, &org, None).unwrap());
    node.eraser().round(crate::bus::now_ms()).await;

    assert_clear(&node, &org);
    assert!(node.erasure(&org).unwrap().removed.statistics_rows >= 1);
    assert!(!own.exists());
    assert_eq!(journal_rows(&shared, &org), 0);
    for other in others {
        assert_eq!(node.status(other), "active");
        assert!(node.erasure(other).is_none());
        assert_eq!(
            node.messages(&running.bus, other, "orders.created"),
            ["patient"]
        );
        assert!(traffic_rows(other) >= 1);
        assert_eq!(journal_rows(&shared, other), 2);
        node.publish(&running.bus, other, "orders.created", "still")
            .unwrap();
    }
    assert_eq!(journal_rows(&foreign, others[0]), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_start_with_nothing_marked_removes_nothing() {
    let node = Node::new(&unique_instance());
    let org = create_organization(&node.pool, "Szpital", "szpital", None, None, None, None)
        .unwrap()
        .org_id;
    {
        let running = node.start();
        fill(&node, &running.bus, &org);
    }
    let journal = write_journal(&node, "journal", &[(&org, 2)]);
    // Set aside is not deleted.
    node.pool
        .write()
        .unwrap()
        .execute(
            "UPDATE organizations SET status = 'suspended' WHERE org_id = ?1",
            [&org],
        )
        .unwrap();
    let running = node.start();
    node.eraser().round(crate::bus::now_ms()).await;
    assert!(node.erasure(&org).is_none());
    assert_eq!(journal_rows(&journal, &org), 2);
    assert!(traffic_rows(&org) >= 1);
    assert_eq!(
        node.messages(&running.bus, &org, "orders.created"),
        ["patient"]
    );

    // A record of work that the status does not back is not acted on.
    node.pool
        .write()
        .unwrap()
        .execute(
            "INSERT INTO org_erasures (org_id, org_name, request_id, requested_on_node, requested_at_ms) \
             VALUES (?1, 'Szpital', 'r', 'n', 1)",
            [&org],
        )
        .unwrap();
    node.eraser().round(crate::bus::now_ms()).await;
    assert_eq!(
        node.messages(&running.bus, &org, "orders.created"),
        ["patient"]
    );
    assert_eq!(journal_rows(&journal, &org), 2);
    assert!(!node.erasure(&org).unwrap().done);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_crash_after_any_step_leaves_work_the_next_start_finishes() {
    for done in 0..=STEPS.len() {
        let node = Node::new(&unique_instance());
        let org = create_organization(&node.pool, "Szpital", "szpital", None, None, None, None)
            .unwrap()
            .org_id;
        write_journal(&node, "journal", &[(&org, 4)]);
        {
            let running = node.start();
            fill(&node, &running.bus, &org);
            delete_organization(&node.pool, &org, None).unwrap();
            let job = node.erasure(&org).unwrap();
            let eraser = node.eraser();
            for step in &STEPS[..done] {
                eraser.run(*step, &job).await.unwrap();
            }
            // The process ends here: nothing said that the work was finished.
        }
        assert!(!node.erasure(&org).unwrap().done, "after {done} steps");
        let _running = node.start();
        node.eraser().round(crate::bus::now_ms()).await;
        assert_clear(&node, &org);
        let account = node.erasure(&org).unwrap();
        assert!(account.done, "after {done} steps: {:?}", account.last_error);
        assert_eq!(
            (account.removed.topics, account.removed.journal_rows),
            (1, 4),
            "counted once, after {done} steps"
        );
    }
}

/// The rows of the topics go before their files: a node that stopped between the
/// two still finds the files.
#[tokio::test(flavor = "multi_thread")]
async fn a_crash_between_the_rows_and_the_files_leaves_no_files() {
    let node = Node::new(&unique_instance());
    let org = create_organization(&node.pool, "Szpital", "szpital", None, None, None, None)
        .unwrap()
        .org_id;
    {
        let running = node.start();
        fill(&node, &running.bus, &org);
        delete_organization(&node.pool, &org, None).unwrap();
        repository::bus_topics_delete_by_org(&node.pool, node.instance.as_str(), &org).unwrap();
    }
    assert!(node.topic_dir(&org, "orders.created").exists());
    let _running = node.start();
    node.eraser().round(crate::bus::now_ms()).await;
    assert_clear(&node, &org);
    assert_eq!(node.erasure(&org).unwrap().removed.topics, 1);
}

/// A step removes and only then knows how much: the process that ends between
/// the two leaves a number that is too low, and the page must not show it as the
/// whole.
#[tokio::test(flavor = "multi_thread")]
async fn a_crash_before_the_count_leaves_a_number_that_says_at_least() {
    for step in [Step::Bus, Step::Journals] {
        let node = Node::new(&unique_instance());
        let org = create_organization(&node.pool, "Szpital", "szpital", None, None, None, None)
            .unwrap()
            .org_id;
        write_journal(&node, "journal", &[(&org, 4)]);
        {
            let running = node.start();
            fill(&node, &running.bus, &org);
            delete_organization(&node.pool, &org, None).unwrap();
            let job = node.erasure(&org).unwrap();
            topics::test_hooks::at("org_data_removed", &org, "", || panic!("it ends here"));
            assert!(node.eraser().run(step, &job).await.is_err());
        }
        assert!(!node.erasure(&org).unwrap().removed.at_least);
        let _running = node.start();
        node.eraser().round(crate::bus::now_ms()).await;
        assert_clear(&node, &org);
        let account = node.erasure(&org).unwrap();
        assert!(account.done);
        assert!(account.removed.at_least, "{step:?}: {:?}", account.removed);
        let counted = (account.removed.topics, account.removed.journal_rows);
        assert_eq!(counted, if step == Step::Bus { (0, 4) } else { (1, 0) });
        assert!(node.audit("org.data_removed", &org)[0]
            .1
            .contains("\"at_least\":true"));
    }
}

/// The pumps of the removed bridges get a few seconds to end. The count does not
/// wait for them.
#[tokio::test(flavor = "multi_thread")]
async fn what_was_removed_is_counted_before_the_pumps_are_waited_for() {
    let node = Node::new(&unique_instance());
    let org = create_organization(&node.pool, "Szpital", "szpital", None, None, None, None)
        .unwrap()
        .org_id;
    {
        let running = node.start();
        fill(&node, &running.bus, &org);
        add_external_journal(&node, &org);
        delete_organization(&node.pool, &org, None).unwrap();
        let job = node.erasure(&org).unwrap();
        let eraser = node.eraser();
        let counted = async {
            while node.erasure(&org).unwrap().removed.bridges == 0 {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        };
        tokio::select! {
            biased;
            () = counted => {}
            done = eraser.run(Step::Bus, &job) => panic!("waited first: {done:?}"),
        }
        // The process ends in the wait.
    }
    let _running = node.start();
    node.eraser().round(crate::bus::now_ms()).await;
    let removed = node.erasure(&org).unwrap().removed;
    assert_eq!((removed.topics, removed.bridges), (1, 1));
    assert!(!removed.at_least);
}

/// The configuration of a bridge is in one database and what it did here in
/// another: a process that ends between the two still finds the second.
#[tokio::test(flavor = "multi_thread")]
async fn a_crash_between_a_bridge_and_its_history_leaves_no_history() {
    use crate::bus::bridge::status;
    let node = Node::new(&unique_instance());
    let org = create_organization(&node.pool, "Szpital", "szpital", None, None, None, None)
        .unwrap()
        .org_id;
    let history = |bus: &BusService| -> Vec<(String, i64)> {
        let db = bus.local_db().read().unwrap();
        ["bus_bridge_state", "bus_bridge_samples"]
            .iter()
            .flat_map(|table| {
                db.prepare(&format!(
                    "SELECT '{table} ' || bridge_id, COUNT(*) FROM {table} GROUP BY bridge_id"
                ))
                .unwrap()
                .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
                .unwrap()
                .collect::<rusqlite::Result<Vec<_>>>()
                .unwrap()
            })
            .collect()
    };
    {
        let running = node.start();
        fill(&node, &running.bus, &org);
        add_external_journal(&node, &org);
        add_external_bridge(&node, DEFAULT_ORG_ID, "b-kept", "db.example.test");
        for bridge in ["b-1", "b-kept"] {
            let db = running.bus.local_db();
            status::write_state(db, bridge, "r-1", Some(1), None).unwrap();
            let sample = status::Sample {
                sampled_at_ms: crate::bus::now_ms(),
                lag: 1,
                out_msgs: 1,
                in_msgs: 0,
                errors: 0,
            };
            status::write_sample(db, bridge, "r-1", &sample).unwrap();
        }
        delete_organization(&node.pool, &org, None).unwrap();
        let job = node.erasure(&org).unwrap();
        topics::test_hooks::at("org_bridges_deleted", &org, "", || panic!("it ends here"));
        assert!(node.eraser().run(Step::Bus, &job).await.is_err());
        assert_eq!(history(&running.bus).len(), 4, "the crash came before it");
    }
    let running = node.start();
    node.eraser().round(crate::bus::now_ms()).await;
    assert!(node.erasure(&org).unwrap().done);
    assert_eq!(
        history(&running.bus),
        [
            ("bus_bridge_state b-kept".to_string(), 1),
            ("bus_bridge_samples b-kept".to_string(), 1)
        ]
    );
}

/// A state of a bridge, as its supervisor stores it.
fn store_state(bus: &BusService, bridge_id: &str) {
    crate::bus::bridge::status::write_state(bus.local_db(), bridge_id, "r-1", Some(1), None)
        .unwrap();
}

fn has_state(bus: &BusService, bridge_id: &str) -> bool {
    crate::bus::bridge::status::read_state(bus.local_db(), bridge_id, "r-1")
        .unwrap()
        .is_some()
}

/// The purge of one organization, while another one gets a bridge on the same
/// instance.
#[test]
fn a_bridge_created_during_a_purge_keeps_its_history() {
    let node = Arc::new(Node::new(&unique_instance()));
    let org = create_organization(&node.pool, "Szpital", "szpital", None, None, None, None)
        .unwrap()
        .org_id;
    let running = node.start();
    store_state(&running.bus, "b-gone");
    {
        let (node, bus) = (node.clone(), running.bus.clone());
        topics::test_hooks::at(
            "bridge_history_listed",
            running.bus.instance_id(),
            "",
            move || {
                add_external_bridge(&node, DEFAULT_ORG_ID, "b-new", "db.example.test");
                store_state(&bus, "b-new");
            },
        );
    }
    running.bus.purge_org(&org).unwrap();
    assert!(!has_state(&running.bus, "b-gone"));
    assert!(has_state(&running.bus, "b-new"));
}

/// The process ended between a late write of the history of a bridge and its
/// removal, after the account of the organization was closed.
#[tokio::test(flavor = "multi_thread")]
async fn a_start_removes_the_history_of_a_bridge_that_is_gone() {
    let node = Node::new(&unique_instance());
    let running = node.start();
    store_state(&running.bus, "b-gone");
    let started = crate::bus::bridge::supervisor::start_for_instance(running.bus.clone(), None);
    for _ in 0..100 {
        if !has_state(&running.bus, "b-gone") {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    crate::bus::bridge::supervisor::stop_instance(node.instance.as_str());
    assert!(started, "the supervisor was running before the test");
    assert!(!has_state(&running.bus, "b-gone"));
}

/// The server goes on with an `INSERT` whose bridge was stopped. Nobody is told
/// that the writes have ended before that can be over.
#[tokio::test(flavor = "multi_thread")]
async fn the_last_insert_of_a_journal_is_waited_for() {
    let node = Arc::new(Node::new(&unique_instance()));
    let org = create_organization(&node.pool, "Szpital", "szpital", None, None, None, None)
        .unwrap()
        .org_id;
    let _running = node.start();
    add_external_journal(&node, &org);
    delete_organization(&node.pool, &org, None).unwrap();
    let seen = Arc::new(std::sync::Mutex::new(None));
    let job = node.erasure(&org).unwrap();
    let started = std::time::Instant::now();
    {
        let (node, seen, org) = (node.clone(), seen.clone(), org.clone());
        topics::test_hooks::at("org_writes_ended", &org.clone(), "", move || {
            *seen.lock().unwrap() =
                Some((started.elapsed(), node.erasure(&org).unwrap().writes_ended));
        });
    }
    node.eraser().run(Step::WritesEnded, &job).await.unwrap();
    let (waited, told) = seen.lock().unwrap().take().expect("it was reached");
    assert!(waited >= LAST_INSERT && !told);
    assert!(node.erasure(&org).unwrap().writes_ended);
}

/// Requests that were under way when the organization was deleted write nothing
/// behind the back of the worker.
#[tokio::test(flavor = "multi_thread")]
async fn a_bridge_created_late_is_refused_and_leaves_no_key() {
    use crate::bus::bridge::model::{BridgeConfig, BridgeKind, BridgeRoute, RouteDirection};
    use crate::bus::bridge::store::{create_bridge, Actor, BridgeStoreError};
    let node = Arc::new(Node::new(&unique_instance()));
    let org = create_organization(&node.pool, "Szpital", "szpital", None, None, None, None)
        .unwrap()
        .org_id;
    let running = node.start();
    fill(&node, &running.bus, &org);
    let keys = |node: &Node| -> i64 {
        let db = node.pool.read().unwrap();
        db.query_row("SELECT COUNT(*) FROM api_keys", [], |r| r.get(0))
            .unwrap()
    };
    let before = keys(&node);
    delete_organization(&node.pool, &org, None).unwrap();

    let refused = Arc::new(std::sync::Mutex::new(None));
    {
        let (node, refused, org) = (node.clone(), refused.clone(), org.clone());
        let object = |value: serde_json::Value| value.as_object().unwrap().clone();
        let config = BridgeConfig {
            name: "maszyny".to_string(),
            kind: BridgeKind::Mqtt,
            environment: "prod".to_string(),
            endpoint: object(serde_json::json!({"hosts": ["broker.example.test"]})),
            tls: Default::default(),
            auth: object(serde_json::json!({"mechanism": "plain", "username": "svc"})),
            limits: None,
            routes: vec![BridgeRoute {
                route_id: uuid::Uuid::new_v4().to_string(),
                direction: RouteDirection::Out,
                topic: "orders.created".to_string(),
                enabled: true,
                external: serde_json::Value::Null,
                mapping: serde_json::Value::Null,
                loop_guard: serde_json::Value::Null,
                on_reject: serde_json::Value::Null,
                created_at_ms: None,
            }],
        };
        // The bridges were listed and removed; the topic is still there.
        topics::test_hooks::at("org_bridges_deleted", &org.clone(), "", move || {
            let actor = Actor {
                user_id: None,
                node_id: None,
            };
            let late = create_bridge(
                &node.pool,
                node.instance.as_str(),
                &org,
                &config,
                actor,
                &[],
            );
            *refused.lock().unwrap() = Some(late);
        });
    }
    node.eraser().round(crate::bus::now_ms()).await;
    let refused = refused.lock().unwrap().take().expect("it was asked");
    assert!(
        matches!(&refused, Err(BridgeStoreError::OrganizationDeleted(id)) if *id == org),
        "{:?}",
        refused.map(|bridge| bridge.bridge_id)
    );
    assert!(node.erasure(&org).unwrap().done);
    assert!(
        repository::bus_bridges::bus_bridge_list(&node.pool, node.instance.as_str(), &org)
            .unwrap()
            .is_empty()
    );
    assert_eq!(keys(&node), before);
}

/// The key of the hashed fields travels outside the ledger, so a node that was
/// off still offers it after the others have cleared the organization.
#[tokio::test(flavor = "multi_thread")]
async fn the_key_of_the_hashed_fields_goes_and_is_not_taken_back() {
    use crate::bus::field_hash_key::FieldHashKeys;
    let (a, b, org) = two_nodes_with_org();
    let keys = |node: &Node| {
        FieldHashKeys::new(node.pool.clone(), Arc::new(SettingsCipher::new(&[7u8; 32])))
    };
    let held = |node: &Node, org: &str| {
        repository::bus_field_hash_key_get(&node.pool, org)
            .unwrap()
            .is_some()
    };
    keys(&a).get_or_create(&org).unwrap();
    keys(&a).get_or_create(DEFAULT_ORG_ID).unwrap();
    for key in keys(&a).export().unwrap() {
        assert!(keys(&b).adopt(&key).unwrap());
    }

    assert!(delete_organization(&a.pool, &org, None).unwrap());
    {
        let _running = a.start();
        a.eraser().round(crate::bus::now_ms()).await;
    }
    assert!(a.erasure(&org).unwrap().done);
    assert!(!held(&a, &org));
    assert!(held(&a, DEFAULT_ORG_ID));

    // `b` has not heard of it and shares what it holds.
    for key in keys(&b).export().unwrap() {
        assert!(!keys(&a).adopt(&key).unwrap());
    }
    assert!(keys(&a).get_or_create(&org).is_err());
    assert!(!held(&a, &org));

    deliver(&a, &b);
    let _running = b.start();
    b.eraser().round(crate::bus::now_ms()).await;
    assert!(!held(&b, &org));
    assert!(held(&b, DEFAULT_ORG_ID));
}

/// One topic has only its directory here, deleted a moment ago; the other only
/// its row, never opened on this node.
#[tokio::test(flavor = "multi_thread")]
async fn topics_are_counted_by_name_whatever_is_left_of_them() {
    let (a, b, org) = two_nodes_with_org();
    let bus_a = a.engine();
    a.create_topic(&bus_a, &org, "orders.old");
    deliver(&a, &b);
    let running = b.start();
    b.publish(&running.bus, &org, "orders.old", "one").unwrap();
    a.delete_topic(&bus_a, &org, "orders.old");
    a.create_topic(&bus_a, &org, "orders.new");
    deliver(&a, &b);
    let held = || crate::bus::native::org_footprint(&b.pool, b.instance.as_str(), &org).unwrap();
    assert_eq!((held().topics, held().at_least), (2, false));
    delete_organization(&b.pool, &org, None).unwrap();
    b.eraser().round(crate::bus::now_ms()).await;
    let removed = b.erasure(&org).unwrap().removed;
    assert_eq!((removed.topics, removed.at_least), (2, false));
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn a_directory_that_cannot_be_read_is_not_counted_as_empty() {
    use std::os::unix::fs::PermissionsExt;
    let node = Node::new(&unique_instance());
    let org = create_organization(&node.pool, "Szpital", "szpital", None, None, None, None)
        .unwrap()
        .org_id;
    let running = node.start();
    fill(&node, &running.bus, &org);
    let dir = node.topic_dir(&org, "orders.created");
    let allow = |mode| std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(mode));
    allow(0o000).unwrap();
    let held = crate::bus::native::org_footprint(&node.pool, node.instance.as_str(), &org).unwrap();
    allow(0o700).unwrap();
    assert!(held.at_least && held.bytes == 0, "{held:?}");
}

/// The state and the entry that says so are written together.
#[tokio::test(flavor = "multi_thread")]
async fn a_node_is_not_done_without_the_audit_entry_of_it() {
    let node = Node::new(&unique_instance());
    let org = create_organization(&node.pool, "Szpital", "szpital", None, None, None, None)
        .unwrap()
        .org_id;
    let _running = node.start();
    delete_organization(&node.pool, &org, None).unwrap();
    let run = |sql: &str| node.pool.write().unwrap().execute_batch(sql).unwrap();
    run(
        "CREATE TRIGGER no_entry BEFORE INSERT ON audit_log WHEN NEW.action = 'org.data_removed' \
         BEGIN SELECT RAISE(ABORT, 'the disk is full'); END",
    );
    node.eraser().round(crate::bus::now_ms()).await;
    assert!(!node.erasure(&org).unwrap().done);
    run("DROP TRIGGER no_entry");
    node.eraser().round(crate::bus::now_ms()).await;
    assert!(node.erasure(&org).unwrap().done);
    assert_eq!(node.audit("org.data_removed", &org).len(), 1);
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn a_failure_is_told_and_tried_again_after_a_pause() {
    use std::os::unix::fs::PermissionsExt;
    let node = Node::new(&unique_instance());
    let org = create_organization(&node.pool, "Szpital", "szpital", None, None, None, None)
        .unwrap()
        .org_id;
    let running = node.start();
    fill(&node, &running.bus, &org);
    delete_organization(&node.pool, &org, None).unwrap();
    assert_eq!(alarms(&node.pool).unwrap(), ErasureAlarms::default());

    let dir = node.topic_dir(&org, "orders.created");
    let allow = |mode| std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(mode));
    allow(0o500).unwrap();
    let eraser = node.eraser();
    eraser.round(crate::bus::now_ms()).await;
    let failed = node.erasure(&org).unwrap();
    assert!(!failed.done && failed.last_error.is_some());
    assert_eq!(failed.attempts, 1);
    assert_eq!(alarms(&node.pool).unwrap().failing, 1);
    assert_eq!(node.audit("org.data_removal_failed", &org).len(), 1);
    assert!(
        node.publish(&running.bus, &org, "orders.created", "x")
            .is_err(),
        "nothing is written to what could not be removed"
    );

    allow(0o700).unwrap();
    eraser.round(failed.next_attempt_at_ms - 1).await;
    assert_eq!(
        node.erasure(&org).unwrap().attempts,
        1,
        "not before its time"
    );
    eraser.round(failed.next_attempt_at_ms).await;
    assert!(node.erasure(&org).unwrap().done);
    assert_clear(&node, &org);
    assert_eq!(alarms(&node.pool).unwrap(), ErasureAlarms::default());
}

#[test]
fn a_deletion_is_not_undone_by_a_later_edit_and_wins_over_one_it_lost_to() {
    let (a, b, org) = two_nodes_with_org();
    delete_organization(&a.pool, &org, None).unwrap();
    let deletion = operations_of(&a).pop().unwrap();
    assert_eq!(deletion.body.resource_id, org);

    // An edit made on another node a minute later, before it heard of it.
    let mut edit = deletion.clone();
    edit.body.hlc_timestamp.wall_time_ms += 60_000;
    edit.body.changed_fields = [("name", "Nowa nazwa"), ("status", "active")]
        .into_iter()
        .map(|(field, value)| {
            (
                field.to_string(),
                crate::sync::ledger::FieldValue::String(value.to_string()),
            )
        })
        .collect();

    // On B the edit is there first, and the deletion is the older operation.
    apply(std::slice::from_ref(&edit), &b);
    assert_eq!(b.status(&org), "active");
    assert!(b.erasure(&org).is_none());
    apply(&[deletion], &b);
    assert_eq!(b.status(&org), "deleted");
    assert!(b.erasure(&org).is_some());

    // On A the edit comes after the deletion.
    apply(&[edit], &a);
    assert_eq!(a.status(&org), "deleted");
}

/// Operations of a node that had not heard of the deletion yet do not bring a
/// row of the organization back.
#[test]
fn a_topic_of_a_deleted_organization_does_not_arrive() {
    let (a, b, org) = two_nodes_with_org();
    let bus_b = b.engine();
    let arrived = || {
        repository::bus_topic_list(&a.pool, a.instance.as_str(), &org)
            .unwrap()
            .into_iter()
            .map(|topic| topic.name)
            .collect::<Vec<_>>()
    };
    b.create_topic(&bus_b, &org, "orders.early");
    deliver(&b, &a);
    assert_eq!(arrived(), ["orders.early"]);
    b.create_topic(&bus_b, &org, "orders.late");
    delete_organization(&a.pool, &org, None).unwrap();
    deliver(&b, &a);
    assert_eq!(arrived(), ["orders.early"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_default_organization_is_never_deleted() {
    let (a, b, org) = two_nodes_with_org();
    delete_organization(&a.pool, &org, None).unwrap();
    let mut forged = operations_of(&a).pop().unwrap();
    forged.body.resource_id = DEFAULT_ORG_ID.to_string();
    forged.body.org_id = DEFAULT_ORG_ID.to_string();
    apply(&[forged.clone()], &b);
    forged.body.action = ActionType::Delete;
    forged.body.hlc_timestamp.wall_time_ms += 1;
    apply(&[forged], &b);
    assert_eq!(b.status(DEFAULT_ORG_ID), "active");

    // Also when a database says so already.
    b.pool
        .write()
        .unwrap()
        .execute(
            "UPDATE organizations SET status = 'deleted' WHERE org_id = ?1",
            [DEFAULT_ORG_ID],
        )
        .unwrap();
    assert!(!erasures::org_erasures_reconcile(&b.pool)
        .unwrap()
        .contains(&DEFAULT_ORG_ID.to_string()));
    assert!(b.erasure(DEFAULT_ORG_ID).is_none());
}

/// Deleted by a build that only set the status: its data is still here.
#[tokio::test(flavor = "multi_thread")]
async fn an_organization_deleted_before_this_build_is_cleared() {
    let node = Node::new(&unique_instance());
    let org = create_organization(&node.pool, "Szpital", "szpital", None, None, None, None)
        .unwrap()
        .org_id;
    let running = node.start();
    fill(&node, &running.bus, &org);
    node.pool
        .write()
        .unwrap()
        .execute(
            "UPDATE organizations SET status = 'deleted' WHERE org_id = ?1",
            [&org],
        )
        .unwrap();
    node.eraser().round(crate::bus::now_ms()).await;
    assert!(node.erasure(&org).unwrap().done);
    assert_clear(&node, &org);
}

/// A journal in a database the nodes may not delete from.
fn add_external_journal(node: &Node, org: &str) {
    add_external_bridge(node, org, "b-1", "db.example.test");
}

fn add_external_bridge(node: &Node, org: &str, bridge_id: &str, hosts: &str) {
    let hosts: Vec<String> = hosts
        .split(' ')
        .map(|host| format!("{host}:5432"))
        .collect();
    let endpoint = serde_json::json!({
        "backend": "postgres", "hosts": hosts, "database": "audit",
        "schema": "szpital", "table": "message_log", "schema_mode": "external",
        "retention_days": 30,
    });
    node.pool
        .write()
        .unwrap()
        .execute(
            "INSERT INTO bus_bridges (instance_id, org_id, bridge_id, name, kind, enabled, \
                 environment, endpoint_json, tls_json, auth_json, routes_json, key_uid, \
                 created_at_ms, updated_at_ms) \
             VALUES (?1, ?2, ?6, 'Baza szpitala', 'message_log', 0, 'prod', ?3, '{}', ?4, \
                 '[]', ?5, 1, 1)",
            rusqlite::params![
                node.instance.as_str(),
                org,
                endpoint.to_string(),
                r#"{"mechanism":"scram_sha_256","username":"tf"}"#,
                uuid::Uuid::new_v4().to_string(),
                bridge_id,
            ],
        )
        .unwrap();
}

fn databases_of(node: &Node, org: &str) -> Vec<erasures::OrgErasureDatabase> {
    erasures::org_erasure_databases(&node.pool, org).unwrap()
}

/// The first host that answers is written to, so the order says which database it
/// is.
#[test]
fn two_orders_of_the_hosts_are_two_databases() {
    let instance = unique_instance();
    let ids: Vec<String> = [
        "q.example.test p.example.test",
        "p.example.test q.example.test",
    ]
    .iter()
    .map(|hosts| {
        let node = Node::new(&instance);
        insert_org(&node, "o-1", "Szpital");
        add_external_bridge(&node, "o-1", "b-1", hosts);
        delete_organization(&node.pool, "o-1", None).unwrap();
        databases_of(&node, "o-1").remove(0).target_id
    })
    .collect();
    assert_ne!(ids[0], ids[1]);
}

/// Split, two nodes kept the statistics in two databases under the one setting.
/// What the administrator of one says is not about the other.
#[tokio::test(flavor = "multi_thread")]
async fn two_databases_of_the_statistics_are_confirmed_one_by_one() {
    use erasures::ErasureDatabaseState::{Confirmed, Pending};
    let (a, b, org) = two_nodes_with_org();
    let admin = user(&a);
    let setting = traffic::PgBridgeRef {
        instance_id: a.instance.to_string(),
        org_id: DEFAULT_ORG_ID.to_string(),
        bridge_id: "b-stats".to_string(),
    };
    for (node, host) in [(&a, "q.example.test"), (&b, "p.example.test")] {
        add_external_bridge(node, DEFAULT_ORG_ID, "b-stats", host);
        node.pool
            .write()
            .unwrap()
            .execute(
                "INSERT OR REPLACE INTO settings (key, value) VALUES (?1, ?2)",
                [traffic::settings::PG_BRIDGE_KEY, &setting.to_json()],
            )
            .unwrap();
    }
    delete_organization(&a.pool, &org, Some(&admin)).unwrap();
    deliver(&a, &b);
    let only = |node: &Node| {
        let found = databases_of(node, &org);
        assert_eq!(found.len(), 1);
        found.into_iter().next().unwrap()
    };
    let (q, p) = (only(&a), only(&b));
    assert_eq!(q.place(), "q.example.test:5432/audit/szpital");
    assert_eq!(p.place(), "p.example.test:5432/audit/szpital");
    assert_ne!(q.target_id, p.target_id);

    assert!(confirm_database_cleared(&a.pool, &org, &q.target_id, &admin, false).unwrap());
    deliver(&a, &b);
    assert_eq!((only(&a).state, only(&b).state), (Confirmed, Pending));
    // A never wrote to the other one; its word still reaches the node that did.
    assert!(!confirm_database_cleared(&a.pool, &org, &p.target_id, &admin, false).unwrap());
    assert!(confirm_database_cleared(&a.pool, &org, &p.target_id, &admin, true).unwrap());
    deliver(&a, &b);
    assert_eq!(only(&b).state, Confirmed);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_external_database_waits_for_its_administrator_on_every_node() {
    let (a, b, org) = two_nodes_with_org();
    add_external_journal(&a, &org);
    add_external_journal(&b, &org);
    let admin = user(&a);
    {
        let _running = a.start();
        delete_organization(&a.pool, &org, Some(&admin)).unwrap();
        a.eraser().round(crate::bus::now_ms()).await;
    }
    deliver(&a, &b);
    {
        let _running = b.start();
        b.eraser().round(crate::bus::now_ms()).await;
    }
    let databases = |node: &Node| databases_of(node, &org);
    for node in [&a, &b] {
        assert!(node.erasure(&org).unwrap().done, "its own part is done");
        let found = databases(node);
        assert_eq!(found.len(), 1);
        assert!(!found[0].managed);
        assert_eq!(found[0].state, erasures::ErasureDatabaseState::Pending);
        assert_eq!(found[0].label, "Baza szpitala");
        assert_eq!(database_tables(&found[0]), ["message_log"]);
        assert_eq!(alarms(&node.pool).unwrap().waiting_for_confirmation, 1);
    }

    let target = databases(&a)[0].target_id.clone();
    let confirm =
        |target: &str| confirm_database_cleared(&a.pool, &org, target, &admin, false).unwrap();
    assert!(!confirm("another"));
    assert!(confirm(&target));
    assert!(!confirm(&target), "once");
    deliver(&a, &b);
    for node in [&a, &b] {
        let found = databases(node);
        assert_eq!(found[0].state, erasures::ErasureDatabaseState::Confirmed);
        assert_eq!(found[0].confirmed_by.as_deref(), Some(admin.as_str()));
        assert_eq!(alarms(&node.pool).unwrap(), ErasureAlarms::default());
    }
    assert_eq!(a.audit("bus.org.database_cleared", &org).len(), 1);
}
