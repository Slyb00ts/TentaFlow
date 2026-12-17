// =============================================================================
// File: tests/bus_bridge_kafka_chaos.rs - the Kafka bridge when things break
// =============================================================================
// SUM/tentabus/PLAN-M5-MOSTKI.md section 18.13, "Chaos". The counterpart of
// `bus_bridge_amqp_chaos.rs`: every scenario runs traffic in BOTH directions
// through the real runtime (supervisor + Kafka driver + engine) against the
// Kafka of `tests/bridges/docker-compose.yml` (or of `scripts/bridges/with-kafka.sh`
// on a host without docker) while something breaks, and then asserts the
// quality rules of the plan:
//
//   * every id arrives at least once (0 lost), counted by unique
//     (partition, sequence);
//   * duplicates stay within what at-least-once allows: out may send a pump
//     batch again for every request whose answer was lost; in writes nothing
//     twice (exact source dedup, K5) except what the feeder itself sent twice;
//   * per partition the first arrivals are in order;
//   * the bridge is flowing again by itself within a stated bound after the
//     fault goes away.
//
// What breaks, per scenario (the list of 18.13, plus the lead move of 16.9):
//   1. `three_brokers_stopping_the_leader...`: the broker that leads a
//      partition of the out topic is stopped (3-broker profile `kafka3`, RF=3,
//      min.insync.replicas=2), three times, and comes back; recovery <= 30 s;
//   2. `kill_9...`: the same with `kill -9`, with three brokers and with one;
//   3. `one_broker_a_frozen_broker...`: `docker pause` / `kill -STOP` for much
//      longer than `request_timeout_ms`: the routes say `timeout`, the client
//      is rebuilt, no task is left hanging, the flow resumes after the thaw;
//   4. `one_broker_revoked_login...`: the SCRAM credentials of `tf` are deleted
//      in the middle of a run, the connections are cut, the bridge says
//      `auth_refused` and pauses; with the credentials back and the secret set
//      again it resumes;
//   5. `one_broker_revoked_acl...`: a deny ACL on the out topic, then on the in
//      topic: `topic_not_authorized` on that route only, the other one flows;
//   6. `one_broker_the_topic_deleted_under_the_out|in_route...`: that route
//      stops with a code, the other one flows;
//   7. `one_broker_latency...` and `one_broker_resets...`: toxiproxy on the
//      PROXIED listener (docker only; the Mac has no toxiproxy);
//   8. `three_brokers_a_produce_timeout_of_one_partition...`: the question the
//      K3 notes left to this wave: does one partition's timeout have to cost
//      the whole connection (the in route shares it);
//   9. `tentabus_leadership_moves...`: `transfer_leader` in a loop for the target
//      topic of an in route: 0 lost, 0 duplicates;
//  10. `one_broker_an_out_only_bridge_...`: a bridge with an out route only, the
//      whole cluster (its one broker) frozen: the bridge must learn it (a
//      connection fault, the connection rebuilt), not sit in route retries;
//  11. `three_brokers_a_rolling_restart_...`: one broker after the other is
//      restarted about every 15 s, so the failures come more often than
//      `STABLE_AFTER` and the pump backoff accumulates: the flow must be
//      back within an explicit bound after the last restart.
//
// The foreign clients (the reader of the out topic and the feeder of the in
// topic) are rskafka clients of this file that survive a broker going away:
// they rebuild their connection and go on; the feeder counts what it sent
// twice (a produce whose answer was lost), the only duplicates `in` may show.
//
// The scenarios share one broker (or one cluster) and break it, so they take
// `EXCLUSIVE` and run one at a time. Run with `-- --ignored --test-threads=1`
// (the gate script does). Without docker the control is `signal`
// (`TENTAFLOW_BRIDGE_TEST_KAFKA_CONTROL`): `with-kafka.sh` for the scenarios
// whose names start with `one_broker_` and `tentabus_`, `with-kafka.sh
// --cluster3` for `three_brokers_`.
// =============================================================================

#[path = "bridges/common.rs"]
mod common;
#[path = "bridges/three_node.rs"]
mod three;

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use bytes::Bytes;
use parking_lot::Mutex;
use rskafka::client::partition::{Compression, PartitionClient, UnknownTopicHandling};
use rskafka::client::{Client, ClientBuilder};
use rskafka::record::Record;
use serde_json::json;
use tokio::task::JoinHandle;

use common::*;
use tentaflow_core::bus::bridge::backoff::STABLE_AFTER;
use tentaflow_core::bus::bridge::status::BridgeState;
use tentaflow_core::bus::bridge::supervisor::BridgeSupervisor;
use tentaflow_core::bus::ReplicationCoordinator;

/// One chaos scenario at a time: they break the one shared broker.
static EXCLUSIVE: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// Partitions of every topic of a scenario (TentaBus and Kafka alike), so that
/// the TentaBus partition `p` lands on the Kafka partition `p` (an out record
/// without a key goes to the partition of TentaBus modulo the partition count).
const PARTS: u32 = 3;
const SIZE: usize = 256;
/// The out pump's batch (`DEFAULT_MAX_BATCH_MSGS`): a pump that did not get the
/// answer of a produce sends the undelivered rest of its batch again.
const BATCH: usize = 1000;
/// The bound of "recovers by itself" after a broker came back: the pump backoff
/// caps at 60 s.
const WAIT: Duration = Duration::from_secs(60);
/// How long after a freeze of 15 s or more the flow may take to come back: the
/// pump's backoff doubles while the broker does not answer and caps at 60 s,
/// plus its 20 % jitter (PLAN-M5-MOSTKI 3.4); the wait that was running when the
/// broker woke up is the one that counts.
const AFTER_FREEZE: Duration = Duration::from_secs(75);
/// What the plan says a leader change may cost the flow.
const LEADER_RECOVERY: Duration = Duration::from_secs(30);

fn rate_of(name: &str, default: u64) -> u64 {
    std::env::var(name)
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(default)
}

fn run_id() -> String {
    uuid::Uuid::new_v4().simple().to_string()[..10].to_string()
}

fn alive_tasks() -> usize {
    tokio::runtime::Handle::current()
        .metrics()
        .num_alive_tasks()
}

// ---------------------------------------------------------------------------
// Poking the brokers: docker or signals
// ---------------------------------------------------------------------------

fn quiet(program: &str, args: &[&str]) -> bool {
    std::process::Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

/// One broker of the test stack and how to stop, freeze, kill and start it.
#[derive(Clone)]
struct Node {
    label: String,
    control: KafkaControl,
    container: Option<String>,
    pid_file: Option<PathBuf>,
    start_script: Option<PathBuf>,
    addr: Addr,
}

impl Node {
    /// `number` is the broker's number in the files of `with-kafka.sh` (1 for
    /// the single broker, 1..3 in a cluster).
    fn build(b: &KafkaBrokers, number: usize, container: Option<String>, addr: Addr) -> Node {
        let (pid_file, start_script) = match b.control {
            KafkaControl::Docker => {
                assert!(
                    container.is_some(),
                    "the Kafka container of broker {number} is not configured"
                );
                (None, None)
            }
            KafkaControl::Signal => {
                let pids = b
                    .pid_dir
                    .as_ref()
                    .expect("TENTAFLOW_BRIDGE_TEST_KAFKA_PID_DIR is not set");
                let ctl = b
                    .ctl_dir
                    .as_ref()
                    .expect("TENTAFLOW_BRIDGE_TEST_KAFKA_CTL_DIR is not set");
                (
                    Some(pids.join(format!("broker-{number}.pid"))),
                    Some(ctl.join(format!("start-{number}.sh"))),
                )
            }
        };
        Node {
            label: format!("broker {number}"),
            control: b.control,
            container,
            pid_file,
            start_script,
            addr,
        }
    }

    fn single(b: &KafkaBrokers) -> Node {
        Node::build(b, 1, b.container.clone(), b.plain.clone())
    }

    fn member(b: &KafkaBrokers, index: usize) -> Node {
        Node::build(
            b,
            index + 1,
            b.containers.get(index).cloned(),
            b.cluster[index].clone(),
        )
    }

    fn container(&self) -> &str {
        self.container.as_deref().expect("a container")
    }

    fn pid(&self) -> Option<String> {
        let text = std::fs::read_to_string(self.pid_file.as_ref()?).ok()?;
        let pid = text.trim().to_string();
        (!pid.is_empty()).then_some(pid)
    }

    fn signal(&self, signal: &str) -> bool {
        self.pid()
            .is_some_and(|pid| quiet("kill", &[&format!("-{signal}"), &pid]))
    }

    fn running(&self) -> bool {
        match self.control {
            KafkaControl::Docker => {
                let out = std::process::Command::new("docker")
                    .args(["inspect", "-f", "{{.State.Running}}", self.container()])
                    .output();
                out.is_ok_and(|o| String::from_utf8_lossy(&o.stdout).trim() == "true")
            }
            KafkaControl::Signal => self.pid().is_some_and(|pid| quiet("kill", &["-0", &pid])),
        }
    }

    fn wait_gone(&self, within: Duration) -> bool {
        let deadline = Instant::now() + within;
        while self.running() {
            if Instant::now() > deadline {
                return false;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        true
    }

    /// `kill -9` / `docker kill`: no shutdown, no goodbye.
    fn kill(&self) {
        match self.control {
            KafkaControl::Docker => {
                docker(&["kill", self.container()]);
            }
            KafkaControl::Signal => {
                assert!(self.signal("KILL"), "{}: no process to kill", self.label);
            }
        }
        assert!(
            self.wait_gone(Duration::from_secs(30)),
            "{} survived the kill",
            self.label
        );
    }

    /// A planned stop: the broker hands its leaderships over and exits.
    fn stop(&self) {
        match self.control {
            KafkaControl::Docker => {
                docker(&["stop", "-t", "30", self.container()]);
            }
            KafkaControl::Signal => {
                assert!(self.signal("TERM"), "{}: no process to stop", self.label);
                if !self.wait_gone(Duration::from_secs(60)) {
                    self.signal("KILL");
                    self.wait_gone(Duration::from_secs(20));
                }
            }
        }
        assert!(!self.running(), "{} did not stop", self.label);
    }

    /// `docker pause` / `kill -STOP`: the process keeps its sockets and answers
    /// nothing.
    fn freeze(&self) {
        match self.control {
            KafkaControl::Docker => {
                docker(&["pause", self.container()]);
            }
            KafkaControl::Signal => {
                assert!(self.signal("STOP"), "{}: no process to freeze", self.label);
            }
        }
    }

    fn thaw(&self) {
        match self.control {
            KafkaControl::Docker => {
                quiet("docker", &["unpause", self.container()]);
            }
            KafkaControl::Signal => {
                self.signal("CONT");
            }
        }
    }

    /// Starts a stopped broker and waits until its port takes connections.
    fn start(&self) {
        match self.control {
            KafkaControl::Docker => {
                docker(&["start", self.container()]);
            }
            KafkaControl::Signal => {
                let script = self.start_script.as_ref().expect("a start script");
                assert!(
                    quiet(&script.display().to_string(), &[]),
                    "{}: the start script failed",
                    self.label
                );
            }
        }
        wait_listening(&self.addr, Duration::from_secs(180));
    }

    /// Whatever state a failed scenario left the broker in, it runs again.
    fn ensure_up(&self) {
        self.thaw();
        if !self.running() {
            self.start();
        }
    }
}

/// Unfreezes its broker when it goes out of scope, also on a panic.
struct Frozen(Node);

impl Frozen {
    fn new(node: Node) -> Frozen {
        node.freeze();
        Frozen(node)
    }
}

impl Drop for Frozen {
    fn drop(&mut self) {
        self.0.thaw();
    }
}

/// Starts every broker that a failed scenario left stopped or frozen.
struct Revive(Vec<Node>);

impl Drop for Revive {
    fn drop(&mut self) {
        for node in &self.0 {
            node.ensure_up();
        }
    }
}

// ---------------------------------------------------------------------------
// The Kafka tools, and what they say about the cluster
// ---------------------------------------------------------------------------

/// Runs a Kafka tool against the broker `via` of the cluster (the single
/// broker when `None`), on the host or inside the container. Blocking.
fn cli_sync(
    b: &KafkaBrokers,
    via: Option<usize>,
    tool: &str,
    args: &[&str],
) -> Result<String, String> {
    let (mut command, bootstrap) = if let Some(bin) = &b.bin {
        let addr = via.map_or_else(|| b.plain.clone(), |i| b.cluster[i].clone());
        (
            std::process::Command::new(bin.join(format!("{tool}.sh"))),
            addr.hostport(),
        )
    } else {
        let (container, bootstrap) = match via {
            // The cluster's brokers reach each other (and the tools in their
            // containers reach them) on the BROKER listener by container name.
            Some(i) => (b.containers[i].clone(), "localhost:9094".to_string()),
            None => (
                b.container.clone().expect("the Kafka container"),
                format!("localhost:{}", b.plain.port),
            ),
        };
        let mut command = std::process::Command::new("docker");
        command.args([
            "exec",
            "-i",
            &container,
            &format!("/opt/kafka/bin/{tool}.sh"),
        ]);
        (command, bootstrap)
    };
    let out = command
        .args(args)
        .args(["--bootstrap-server", &bootstrap])
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("{tool}: {e}"))?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    } else {
        Err(format!(
            "{tool} {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        ))
    }
}

async fn cli(
    b: &KafkaBrokers,
    via: Option<usize>,
    tool: &'static str,
    args: Vec<String>,
) -> Result<String, String> {
    let b = b.clone();
    tokio::task::spawn_blocking(move || {
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        cli_sync(&b, via, tool, &args)
    })
    .await
    .expect("the tool task")
}

/// A tool call that must work: tried again while the cluster settles.
async fn cli_ok(b: &KafkaBrokers, via: Option<usize>, tool: &'static str, args: &[&str]) -> String {
    let args: Vec<String> = args.iter().map(|a| a.to_string()).collect();
    let mut last = String::new();
    for _ in 0..6 {
        match cli(b, via, tool, args.clone()).await {
            Ok(out) => return out,
            Err(e) => last = e,
        }
        tokio::time::sleep(Duration::from_secs(2)).await;
    }
    panic!("{last}");
}

/// The node ids of the three brokers of the cluster, in the order of
/// `KafkaBrokers::cluster`: the compose file numbers its brokers 4 to 6 (the
/// controllers are 1 to 3), `with-kafka.sh --cluster3` runs brokers 1 to 3.
fn node_ids(b: &KafkaBrokers) -> [i32; 3] {
    match b.control {
        KafkaControl::Docker => [4, 5, 6],
        KafkaControl::Signal => [1, 2, 3],
    }
}

fn index_of(b: &KafkaBrokers, id: i32) -> usize {
    node_ids(b)
        .iter()
        .position(|n| *n == id)
        .unwrap_or_else(|| panic!("broker id {id} is not one of the cluster's"))
}

/// Where a partition lives, as `kafka-topics --describe` says.
#[derive(Debug, Clone)]
struct Place {
    partition: u32,
    leader: Option<i32>,
    replicas: Vec<i32>,
    isr: Vec<i32>,
}

fn field<'a>(line: &'a str, name: &str) -> Option<&'a str> {
    line.split('\t')
        .find_map(|part| part.trim().strip_prefix(name))
        .map(str::trim)
}

fn numbers(text: &str) -> Vec<i32> {
    text.split(',')
        .filter_map(|n| n.trim().parse().ok())
        .collect()
}

async fn describe(b: &KafkaBrokers, via: Option<usize>, topic: &str) -> Result<Vec<Place>, String> {
    let out = cli(
        b,
        via,
        "kafka-topics",
        vec!["--describe".into(), "--topic".into(), topic.into()],
    )
    .await?;
    let mut places: Vec<Place> = out
        .lines()
        .filter_map(|line| {
            Some(Place {
                partition: field(line, "Partition:")?.parse().ok()?,
                leader: field(line, "Leader:")
                    .and_then(|l| l.parse::<i32>().ok())
                    .filter(|l| *l >= 0),
                replicas: numbers(field(line, "Replicas:")?),
                isr: numbers(field(line, "Isr:").unwrap_or("")),
            })
        })
        .collect();
    if places.is_empty() {
        return Err(format!("no partitions of {topic} in: {out}"));
    }
    // The callers index the places by partition.
    places.sort_by_key(|place| place.partition);
    Ok(places)
}

/// Waits until every partition of `topics` has a leader and all its replicas
/// in sync again (the next broker may only be stopped then: with
/// `min.insync.replicas=2` a second one down would stop the writes).
async fn wait_serving(
    b: &KafkaBrokers,
    via: Option<usize>,
    topics: &[&str],
    within: Duration,
) -> bool {
    let deadline = Instant::now() + within;
    loop {
        let mut all = true;
        for topic in topics {
            match describe(b, via, topic).await {
                Ok(places) => {
                    all &= places
                        .iter()
                        .all(|p| p.leader.is_some() && p.isr.len() == p.replicas.len())
                }
                Err(_) => all = false,
            }
        }
        if all {
            return true;
        }
        if Instant::now() > deadline {
            return false;
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
}

async fn create_topic(
    b: &KafkaBrokers,
    via: Option<usize>,
    cluster: bool,
    name: &str,
    assignment: Option<&[Vec<i32>]>,
    configs: &[&str],
) {
    let mut args: Vec<String> = vec!["--create".into(), "--topic".into(), name.into()];
    match assignment {
        Some(rows) => {
            let text: Vec<String> = rows
                .iter()
                .map(|r| r.iter().map(i32::to_string).collect::<Vec<_>>().join(":"))
                .collect();
            args.extend(["--replica-assignment".into(), text.join(",")]);
        }
        None => args.extend([
            "--partitions".into(),
            PARTS.to_string(),
            "--replication-factor".into(),
            if cluster { "3" } else { "1" }.into(),
        ]),
    }
    for config in configs {
        args.extend(["--config".into(), (*config).to_string()]);
    }
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    cli_ok(b, via, "kafka-topics", &args).await;
}

async fn delete_topic(b: &KafkaBrokers, via: Option<usize>, name: &str) {
    cli_ok(b, via, "kafka-topics", &["--delete", "--topic", name]).await;
}

/// The three partitions led by the three brokers in turn, every broker a
/// follower of the other two.
fn spread(ids: [i32; 3]) -> Vec<Vec<i32>> {
    vec![
        vec![ids[0], ids[1], ids[2]],
        vec![ids[1], ids[2], ids[0]],
        vec![ids[2], ids[0], ids[1]],
    ]
}

fn hostports(addrs: &[Addr]) -> Vec<String> {
    addrs.iter().map(Addr::hostport).collect()
}

// ---------------------------------------------------------------------------
// Foreign clients that survive the brokers going away
// ---------------------------------------------------------------------------

async fn kclient(hosts: &[String]) -> Result<Client, String> {
    connect_client(ClientBuilder::new(hosts.to_vec())).await
}

async fn connect_client(builder: ClientBuilder) -> Result<Client, String> {
    match tokio::time::timeout(Duration::from_secs(15), builder.build()).await {
        Ok(Ok(client)) => Ok(client),
        Ok(Err(e)) => Err(e.to_string()),
        Err(_) => Err("connect timed out".to_string()),
    }
}

async fn kpartition(
    client: &Client,
    topic: &str,
    partition: i32,
) -> Result<PartitionClient, String> {
    match tokio::time::timeout(
        Duration::from_secs(15),
        client.partition_client(topic.to_string(), partition, UnknownTopicHandling::Retry),
    )
    .await
    {
        Ok(Ok(pc)) => Ok(pc),
        Ok(Err(e)) => Err(e.to_string()),
        Err(_) => Err("partition lookup timed out".to_string()),
    }
}

/// `distinct_keys`: every record has a key of its own (`<partition>-<n>`), for
/// a target topic that drops a record whose key it has seen (an
/// `idempotency_key` on `key`); otherwise they all carry `k`.
fn kafka_records(partition: u32, range: std::ops::Range<u64>, distinct_keys: bool) -> Vec<Record> {
    range
        .map(|n| Record {
            key: Some(if distinct_keys {
                Bytes::from(format!("{partition}-{n}"))
            } else {
                Bytes::from_static(b"k")
            }),
            value: Some(payload(partition, n, SIZE)),
            headers: BTreeMap::new(),
            timestamp: rskafka::chrono::Utc::now(),
        })
        .collect()
}

/// A reader of every partition of the out topic that records every id it sees
/// and goes on after a broker went away (it asks the cluster again).
struct KafkaTap {
    ids: Arc<Mutex<Vec<(u32, u64)>>>,
    tasks: Vec<JoinHandle<()>>,
}

impl KafkaTap {
    fn start(hosts: Vec<String>, topic: String) -> KafkaTap {
        let ids = Arc::new(Mutex::new(Vec::new()));
        let tasks = (0..PARTS as i32)
            .map(|p| {
                let (hosts, topic, ids) = (hosts.clone(), topic.clone(), ids.clone());
                tokio::spawn(async move {
                    let mut next = 0i64;
                    loop {
                        let _ = Self::session(&hosts, &topic, p, &mut next, &ids).await;
                        tokio::time::sleep(Duration::from_millis(300)).await;
                    }
                })
            })
            .collect();
        KafkaTap { ids, tasks }
    }

    async fn session(
        hosts: &[String],
        topic: &str,
        partition: i32,
        next: &mut i64,
        ids: &Mutex<Vec<(u32, u64)>>,
    ) -> Result<(), String> {
        let client = kclient(hosts).await?;
        let reader = kpartition(&client, topic, partition).await?;
        loop {
            let (records, _) = tokio::time::timeout(
                Duration::from_secs(10),
                reader.fetch_records(*next, 1..4 * 1024 * 1024, 500),
            )
            .await
            .map_err(|_| "fetch timed out".to_string())?
            .map_err(|e| e.to_string())?;
            if records.is_empty() {
                continue;
            }
            let mut ids = ids.lock();
            for fetched in records {
                *next = fetched.offset + 1;
                if let Some(id) = fetched.record.value.as_deref().and_then(parse_id) {
                    ids.push(id);
                }
            }
        }
    }

    fn len(&self) -> usize {
        self.ids.lock().len()
    }

    fn ids(&self) -> Vec<(u32, u64)> {
        self.ids.lock().clone()
    }
}

impl Drop for KafkaTap {
    fn drop(&mut self) {
        for task in &self.tasks {
            task.abort();
        }
    }
}

struct Feeding {
    _client: Client,
    parts: Vec<PartitionClient>,
}

async fn open_feeding(hosts: &[String], topic: &str) -> Result<Feeding, String> {
    // One attempt per request: the client's own retry of a produce whose answer
    // was lost (a broker killed after it wrote) would put a record into the
    // source twice without the feeder knowing, and the bridge would carry both
    // across. The feeder sends such a chunk again itself and counts it.
    let client = connect_client(ClientBuilder::new(hosts.to_vec()).backoff_config(
        rskafka::BackoffConfig {
            deadline: Some(Duration::ZERO),
            ..Default::default()
        },
    ))
    .await?;
    let mut parts = Vec::new();
    for p in 0..PARTS as i32 {
        parts.push(kpartition(&client, topic, p).await?);
    }
    Ok(Feeding {
        _client: client,
        parts,
    })
}

/// Writes the sequences `0..per_partition` to every partition of `topic` at
/// about `rate` a second (all partitions together), in chunks of 100 per
/// partition. A chunk the broker did not confirm is sent again on a new
/// connection; the number of records sent again is returned (the duplicates
/// this feeder may add to the topic). While `paused` is set it writes nothing.
async fn feed_kafka(
    hosts: Vec<String>,
    topic: String,
    per_partition: u64,
    rate: u64,
    paused: Arc<AtomicBool>,
    distinct_keys: bool,
) -> Result<u64, String> {
    let started = Instant::now();
    let give_up = started + Duration::from_secs(900);
    let mut session: Option<Feeding> = None;
    let mut next = 0u64;
    let mut resent = 0u64;
    while next < per_partition {
        while paused.load(Ordering::Relaxed) {
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        let end = (next + 100).min(per_partition);
        let mut done = [false; PARTS as usize];
        while !done.iter().all(|d| *d) {
            if Instant::now() > give_up {
                return Err(format!("the feeder gave up at {next} of {per_partition}"));
            }
            if session.is_none() {
                match open_feeding(&hosts, &topic).await {
                    Ok(s) => session = Some(s),
                    Err(_) => {
                        tokio::time::sleep(Duration::from_millis(300)).await;
                        continue;
                    }
                }
            }
            for p in 0..PARTS as usize {
                if done[p] {
                    continue;
                }
                let sent = {
                    let feeding = session.as_ref().expect("a session");
                    tokio::time::timeout(
                        Duration::from_secs(30),
                        feeding.parts[p].produce(
                            kafka_records(p as u32, next..end, distinct_keys),
                            Compression::NoCompression,
                        ),
                    )
                    .await
                };
                match sent {
                    Ok(Ok(_)) => done[p] = true,
                    _ => {
                        resent += end - next;
                        session = None;
                        tokio::time::sleep(Duration::from_millis(300)).await;
                        break;
                    }
                }
            }
        }
        next = end;
        if rate > 0 {
            let due = Duration::from_secs_f64((next * u64::from(PARTS)) as f64 / rate as f64);
            if let Some(wait) = due.checked_sub(started.elapsed()) {
                tokio::time::sleep(wait).await;
            }
        }
    }
    Ok(resent)
}

/// The sequences in `topic`, per partition, in log order. A read that does not
/// end within a minute (a broker that stopped answering in the middle of it)
/// is an error, not a hang of the scenario.
async fn read_sequences(hosts: &[String], topic: &str) -> Result<Vec<Vec<u64>>, String> {
    tokio::time::timeout(Duration::from_secs(60), read_all(hosts, topic))
        .await
        .map_err(|_| format!("reading {topic} took more than 60 s"))?
}

async fn read_all(hosts: &[String], topic: &str) -> Result<Vec<Vec<u64>>, String> {
    use rskafka::client::partition::OffsetAt;
    let client = kclient(hosts).await?;
    let mut lists = Vec::new();
    for p in 0..PARTS as i32 {
        let reader = kpartition(&client, topic, p).await?;
        let end = reader
            .get_offset(OffsetAt::Latest)
            .await
            .map_err(|e| e.to_string())?;
        let mut next = reader
            .get_offset(OffsetAt::Earliest)
            .await
            .map_err(|e| e.to_string())?;
        let mut list = Vec::new();
        while next < end {
            let (records, _) = reader
                .fetch_records(next, 1..16 * 1024 * 1024, 500)
                .await
                .map_err(|e| e.to_string())?;
            for fetched in records {
                next = fetched.offset + 1;
                if let Some((_, seq)) = fetched.record.value.as_deref().and_then(parse_id) {
                    list.push(seq);
                }
            }
        }
        lists.push(list);
    }
    Ok(lists)
}

// ---------------------------------------------------------------------------
// Traffic in both directions through one bridge
// ---------------------------------------------------------------------------

#[derive(Clone)]
struct FlowCfg {
    /// Messages a second in each direction (all partitions together).
    rate: u64,
    seconds: u64,
    /// The topics live on the three-broker cluster (RF=3, leaders spread)
    /// and the foreign clients bootstrap from all three.
    cluster: bool,
    /// With `cluster`: replication factor 1, one partition per broker for the
    /// out topic, the in topic on brokers 2 and 3 only.
    isolated: bool,
    /// Where the bridge connects.
    bridge_hosts: Vec<Addr>,
    mechanism: &'static str,
    request_timeout_ms: Option<u64>,
    /// Read the out topic with a `KafkaTap` (a scenario that deletes the topic
    /// reads it itself at the end).
    tap: bool,
    /// Where the foreign clients bootstrap (the plain listeners by default).
    helper_hosts: Option<Vec<String>>,
}

impl FlowCfg {
    fn single(b: &KafkaBrokers, rate: u64, seconds: u64) -> FlowCfg {
        FlowCfg {
            rate,
            seconds,
            cluster: false,
            isolated: false,
            bridge_hosts: vec![b.plain.clone()],
            mechanism: "none",
            request_timeout_ms: None,
            tap: true,
            helper_hosts: None,
        }
    }

    fn cluster(b: &KafkaBrokers, rate: u64, seconds: u64) -> FlowCfg {
        FlowCfg {
            cluster: true,
            bridge_hosts: b.cluster.clone(),
            ..FlowCfg::single(b, rate, seconds)
        }
    }
}

/// Publishes the sequences `0..per_partition` to every partition of the
/// TentaBus topic `topic` at about `rate` a second (all partitions together).
fn publish_out(rig: Arc<Rig>, topic: String, per_partition: u64, rate: u64) -> JoinHandle<()> {
    tokio::spawn(async move {
        let started = Instant::now();
        let mut next = 0u64;
        while next < per_partition {
            let end = (next + 100).min(per_partition);
            for p in 0..PARTS {
                rig.publish_seq(&topic, p, next..end, SIZE, &[], false);
            }
            next = end;
            let due = Duration::from_secs_f64((next * u64::from(PARTS)) as f64 / rate as f64);
            if let Some(wait) = due.checked_sub(started.elapsed()) {
                tokio::time::sleep(wait).await;
            }
        }
    })
}

struct Flow {
    b: KafkaBrokers,
    cluster: bool,
    rig: Arc<Rig>,
    sup: Arc<BridgeSupervisor>,
    bridge: Bridge,
    tap: Option<KafkaTap>,
    in_topic: String,
    k_out: String,
    k_in: String,
    paused: Arc<AtomicBool>,
    helper_hosts: Vec<String>,
    out_task: JoinHandle<()>,
    in_task: JoinHandle<Result<u64, String>>,
    per_partition: u64,
}

/// Closes `sup` from a destructor, whatever thread it runs on: the destructor
/// of a scenario that failed runs on a worker of the runtime that is about to
/// go, and `block_in_place` hands the worker's other tasks to another one
/// while it waits.
fn close_supervisor(sup: &Arc<BridgeSupervisor>) {
    if sup.is_closed() {
        return;
    }
    match tokio::runtime::Handle::try_current() {
        Ok(handle) => {
            tokio::task::block_in_place(|| handle.block_on(sup.close(Duration::from_secs(3))))
        }
        Err(_) => {
            let _ = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .map(|runtime| runtime.block_on(sup.close(Duration::from_secs(3))));
        }
    }
}

/// A scenario that fails unwinds through its `Flow` while the runtime is still
/// up: the generators and the pumps would still be running when the runtime is
/// dropped under them, and a pump that goes to sleep then panics the worker
/// ("a Tokio context was found, but it is being shutdown"), burying the real
/// failure. They are stopped first.
impl Drop for Flow {
    fn drop(&mut self) {
        self.out_task.abort();
        self.in_task.abort();
        close_supervisor(&self.sup);
    }
}

/// Closes a supervisor that `Flow::start` made if it unwinds before the
/// `Flow` that would do it exists (the bridge did not start).
struct Closing(Option<Arc<BridgeSupervisor>>);

impl Closing {
    fn disarm(&mut self) {
        self.0 = None;
    }
}

impl Drop for Closing {
    fn drop(&mut self) {
        if let Some(sup) = &self.0 {
            close_supervisor(sup);
        }
    }
}

struct Finished {
    wire: Option<Quality>,
    inbound: Quality,
    resent: u64,
    /// The ids whose number of copies in the TentaBus topic differs from
    /// their number of copies in the source topic: `(id, in the topic, in the
    /// source)`. An id the source holds twice (a chunk the feeder wrote and
    /// sent again) must be in the topic twice, any other once.
    count_mismatches: Vec<((u32, u64), usize, usize)>,
    /// Ids the source holds more than once.
    source_repeats: usize,
}

impl Flow {
    async fn start(b: &KafkaBrokers, cfg: FlowCfg) -> Flow {
        let rig = Arc::new(Rig::new());
        let run = run_id();
        let (out_topic, in_topic) = (format!("kchaos.{run}.out"), format!("kchaos.{run}.in"));
        let (k_out, k_in) = (format!("tf-chaos-out-{run}"), format!("tf-chaos-in-{run}"));
        rig.topic(&out_topic, PARTS);
        rig.topic(&in_topic, PARTS);
        let via = cfg.cluster.then_some(0);
        if cfg.cluster {
            let ids = node_ids(b);
            if cfg.isolated {
                let alone = ["min.insync.replicas=1"];
                let out_rows: Vec<Vec<i32>> = ids.iter().map(|i| vec![*i]).collect();
                let in_rows = vec![vec![ids[1]], vec![ids[2]], vec![ids[1]]];
                create_topic(b, via, true, &k_out, Some(&out_rows), &alone).await;
                create_topic(b, via, true, &k_in, Some(&in_rows), &alone).await;
            } else {
                create_topic(b, via, true, &k_out, Some(&spread(ids)), &[]).await;
                create_topic(b, via, true, &k_in, Some(&spread(ids)), &[]).await;
            }
        } else {
            create_topic(b, None, false, &k_out, None, &[]).await;
            create_topic(b, None, false, &k_in, None, &[]).await;
        }
        let helper_hosts = cfg.helper_hosts.clone().unwrap_or_else(|| {
            if cfg.cluster {
                hostports(&b.cluster)
            } else {
                vec![b.plain.hostport()]
            }
        });
        let tap = cfg
            .tap
            .then(|| KafkaTap::start(helper_hosts.clone(), k_out.clone()));

        let mut def =
            BridgeDef::kafka(&format!("kc-{run}"), b, &cfg.bridge_hosts[0], cfg.mechanism)
                .endpoint("hosts", json!(hostports(&cfg.bridge_hosts)));
        if let Some(ms) = cfg.request_timeout_ms {
            def = def.endpoint("request_timeout_ms", json!(ms));
        }
        let def = def
            .route(RouteDef::kafka_out(&out_topic, &k_out))
            .route(RouteDef::kafka_in(&in_topic, &[&k_in]).external("start", json!("earliest")));
        let bridge = rig.create_bridge(def);
        rig.set_enabled(&bridge, true);
        let sup = rig.supervisor();
        let mut closing = Closing(Some(sup.clone()));
        assert!(
            wait_running(&sup, &bridge, 0, WAIT).await.is_some()
                && wait_running(&sup, &bridge, 1, WAIT).await.is_some(),
            "the bridge did not start: {:?}",
            snapshot_of(&sup, &bridge)
        );
        tokio::time::sleep(Duration::from_millis(500)).await;

        let per_partition = cfg.rate * cfg.seconds / u64::from(PARTS);
        let out_task = publish_out(rig.clone(), out_topic.clone(), per_partition, cfg.rate);
        let paused = Arc::new(AtomicBool::new(false));
        let in_task = tokio::spawn(feed_kafka(
            helper_hosts.clone(),
            k_in.clone(),
            per_partition,
            cfg.rate,
            paused.clone(),
            false,
        ));
        closing.disarm();
        Flow {
            b: b.clone(),
            cluster: cfg.cluster,
            rig,
            sup,
            bridge,
            tap,
            in_topic,
            k_out,
            k_in,
            paused,
            helper_hosts,
            out_task,
            in_task,
            per_partition,
        }
    }

    fn via(&self) -> Option<usize> {
        self.cluster.then_some(0)
    }

    fn both_running(&self) -> bool {
        route_state(&self.sup, &self.bridge, 0) == Some(BridgeState::Running)
            && route_state(&self.sup, &self.bridge, 1) == Some(BridgeState::Running)
    }

    /// Whether route `index` moved at least `by` messages since `from` (the
    /// out route's delivered counter, the in topic's size).
    fn moved(&self, index: usize, from: u64, by: u64) -> bool {
        let now = if index == 0 {
            route_msgs(&self.sup, &self.bridge, 0)
        } else {
            self.rig.count(&self.in_topic)
        };
        now >= from + by
    }

    fn mark(&self, index: usize) -> u64 {
        if index == 0 {
            route_msgs(&self.sup, &self.bridge, 0)
        } else {
            self.rig.count(&self.in_topic)
        }
    }

    /// How long until both routes are `running` and new messages move in both
    /// directions, from now. A direction whose traffic has been fully made is
    /// not asked to move.
    async fn recovery(&self, within: Duration) -> Option<Duration> {
        let started = Instant::now();
        let (out0, in0) = (self.mark(0), self.mark(1));
        let mut changes: Vec<String> = Vec::new();
        let mut last = String::new();
        let recovered = wait_until(within, || {
            let view = self.glance();
            if view != last {
                changes.push(format!("{:.1}s {view}", started.elapsed().as_secs_f64()));
                last = view;
            }
            self.both_running()
                && (self.out_task.is_finished() || self.moved(0, out0, 200))
                && (self.in_task.is_finished() || self.moved(1, in0, 200))
        })
        .await;
        // How a slow (or failed) recovery went: what each route said, and when.
        if !recovered || started.elapsed() > Duration::from_secs(5) {
            eprintln!("  [recovery] {}", changes.join(" | "));
        }
        recovered.then(|| started.elapsed())
    }

    /// The state, the last error code and the error count of each route.
    fn glance(&self) -> String {
        snapshot_of(&self.sup, &self.bridge)
            .map(|s| {
                s.routes
                    .iter()
                    .map(|r| {
                        format!(
                            "{} {:?} {} #{}",
                            r.direction,
                            r.state,
                            r.last_error.as_ref().map_or("-", |e| e.code.as_str()),
                            r.errors
                        )
                    })
                    .collect::<Vec<_>>()
                    .join(", ")
            })
            .unwrap_or_default()
    }

    /// Waits until route `index` moved `by` messages in `within`.
    async fn moves(&self, index: usize, by: u64, within: Duration) -> bool {
        let from = self.mark(index);
        wait_until(within, || self.moved(index, from, by)).await
    }

    /// Lets the generators finish, waits for everything to arrive and returns
    /// the quality of what the out topic holds (when a tap reads it) and of
    /// what the in topic holds, and how many messages the feeder had to send
    /// again.
    async fn finish(self) -> Finished {
        self.finish_with(true).await
    }

    /// `finish`, leaving the Kafka topics where they are when `delete_topics`
    /// is not set (a scenario that still reads the out topic).
    async fn finish_with(mut self, delete_topics: bool) -> Finished {
        (&mut self.out_task).await.expect("out generator");
        let resent = (&mut self.in_task)
            .await
            .expect("in generator")
            .expect("the feeder wrote every message");
        let total = self.per_partition * u64::from(PARTS);
        let started = Instant::now();
        let mut last = (0usize, 0u64);
        let mut last_change = Instant::now();
        let mut reported = Instant::now();
        let mut in_checked = Instant::now() - Duration::from_secs(10);
        let mut in_complete = false;
        loop {
            let seen = (
                self.tap.as_ref().map_or(0, KafkaTap::len),
                self.rig.count(&self.in_topic),
            );
            if reported.elapsed() > Duration::from_secs(10) {
                reported = Instant::now();
                eprintln!(
                    "  [drain {:.0}s] wire total={} of {} | topic {} of {} | {:?}",
                    started.elapsed().as_secs_f64(),
                    seen.0,
                    total,
                    seen.1,
                    total,
                    snapshot_of(&self.sup, &self.bridge).map(|s| s
                        .routes
                        .iter()
                        .map(|r| (r.direction.clone(), r.state, r.lag, r.msgs, r.errors))
                        .collect::<Vec<_>>())
                );
            }
            if seen != last {
                last = seen;
                last_change = Instant::now();
            }
            // The topic count includes repeats, so it only says when to look.
            if !in_complete && seen.1 >= total && in_checked.elapsed() > Duration::from_secs(2) {
                in_checked = Instant::now();
                in_complete = quality(&self.rig.ids_of(&self.in_topic), PARTS, self.per_partition)
                    .lost
                    .is_empty();
            }
            let wire_complete = self.tap.as_ref().is_none_or(|tap| {
                seen.0 as u64 >= total
                    && quality(&tap.ids(), PARTS, self.per_partition)
                        .lost
                        .is_empty()
            });
            if wire_complete && in_complete {
                break;
            }
            assert!(
                last_change.elapsed() < Duration::from_secs(90)
                    && started.elapsed() < Duration::from_secs(300),
                "no progress for 90 s or not drained in 300 s: wire {} of {}, topic {} of {} (in complete: {in_complete}); {:?}",
                seen.0,
                total,
                seen.1,
                total,
                snapshot_of(&self.sup, &self.bridge)
            );
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
        // Let late duplicates land before they are counted.
        tokio::time::sleep(Duration::from_secs(3)).await;
        let wire = self
            .tap
            .as_ref()
            .map(|tap| quality(&tap.ids(), PARTS, self.per_partition));
        let inbound_ids = self.rig.ids_of(&self.in_topic);
        let inbound = quality(&inbound_ids, PARTS, self.per_partition);
        let (count_mismatches, source_repeats) = self.compare_with_the_source(&inbound_ids).await;
        self.sup.close(Duration::from_secs(5)).await;
        if delete_topics {
            // The topics go; the broker stays tidy for the next scenario.
            for topic in [&self.k_out, &self.k_in] {
                let _ = cli(
                    &self.b,
                    self.via(),
                    "kafka-topics",
                    vec!["--delete".into(), "--topic".into(), topic.clone()],
                )
                .await;
            }
        }
        Finished {
            wire,
            inbound,
            resent,
            count_mismatches,
            source_repeats,
        }
    }

    /// Reads the source topic and compares, id by id, how many copies of it
    /// the TentaBus topic holds: `tb_count(id) == src_count(id)`. A source
    /// that cannot be read fails the scenario (the allowance of "as many as the
    /// feeder sent again" would pass a bridge that repeats records the feeder
    /// never repeated).
    async fn compare_with_the_source(
        &self,
        in_topic_ids: &[(u32, u64)],
    ) -> (Vec<((u32, u64), usize, usize)>, usize) {
        let mut last = String::new();
        let mut lists = None;
        for attempt in 0..3 {
            match read_sequences(&self.helper_hosts, &self.k_in).await {
                Ok(read) => {
                    lists = Some(read);
                    break;
                }
                Err(e) => {
                    eprintln!("  [source] read {} of 3 failed: {e}", attempt + 1);
                    last = e;
                    tokio::time::sleep(Duration::from_secs(2)).await;
                }
            }
        }
        let lists = lists.unwrap_or_else(|| {
            panic!(
                "the source topic {} could not be read, so duplicates cannot be judged: {last}",
                self.k_in
            )
        });
        let mut source: std::collections::HashMap<(u32, u64), usize> =
            std::collections::HashMap::new();
        for (p, list) in lists.iter().enumerate() {
            for seq in list {
                *source.entry((p as u32, *seq)).or_default() += 1;
            }
        }
        let mut topic: std::collections::HashMap<(u32, u64), usize> =
            std::collections::HashMap::new();
        for id in in_topic_ids {
            *topic.entry(*id).or_default() += 1;
        }
        let mut mismatches: Vec<((u32, u64), usize, usize)> = source
            .keys()
            .chain(topic.keys())
            .collect::<std::collections::BTreeSet<_>>()
            .into_iter()
            .filter_map(|id| {
                let (t, s) = (
                    topic.get(id).copied().unwrap_or(0),
                    source.get(id).copied().unwrap_or(0),
                );
                (t != s).then_some((*id, t, s))
            })
            .collect();
        mismatches.sort();
        let repeats = source.values().map(|n| n - 1).sum();
        (mismatches, repeats)
    }
}

fn judge(label: &str, done: &Finished, wire_dups: usize) {
    let inbound = &done.inbound;
    if let Some(wire) = &done.wire {
        eprintln!(
            "[{label}] wire: total={} unique={} dup={} lost={} order_violations={}",
            wire.total,
            wire.unique,
            wire.duplicates,
            wire.lost.len(),
            wire.order_violations
        );
    }
    eprintln!(
        "[{label}] topic: total={} unique={} dup={} lost={} order_violations={} (feeder sent {} again)",
        inbound.total,
        inbound.unique,
        inbound.duplicates,
        inbound.lost.len(),
        inbound.order_violations,
        done.resent
    );
    if let Some(wire) = &done.wire {
        assert!(
            wire.lost.is_empty(),
            "{label}: out lost {:?}",
            &wire.lost[..wire.lost.len().min(10)]
        );
        assert_eq!(
            wire.order_violations, 0,
            "{label}: out order per partition, e.g. {:?}",
            wire.order_examples
        );
        assert!(
            wire.duplicates <= wire_dups,
            "{label}: {} out duplicates, bound {wire_dups}",
            wire.duplicates
        );
    }
    assert!(
        inbound.lost.is_empty(),
        "{label}: in lost {:?}",
        &inbound.lost[..inbound.lost.len().min(10)]
    );
    assert_eq!(
        inbound.order_violations, 0,
        "{label}: in order, e.g. {:?}",
        inbound.order_examples
    );
    // Exact source dedup (K5): the in route writes nothing twice; an id is in
    // the topic as many times as the source holds it (twice only when a chunk
    // the feeder wrote was sent again because the answer was lost), compared
    // id by id.
    eprintln!(
        "[{label}] the source topic holds {} repeated records; copies differing from the source: {}",
        done.source_repeats,
        done.count_mismatches.len()
    );
    assert!(
        done.count_mismatches.is_empty(),
        "{label}: ids whose copies in the topic differ from the source (id, topic, source): {:?} of {} (the feeder sent {} again)",
        &done.count_mismatches[..done.count_mismatches.len().min(10)],
        done.count_mismatches.len(),
        done.resent
    );
}

// ---------------------------------------------------------------------------
// 1 and 2. A broker goes away: stopped (planned) or killed with -9
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
enum Fault {
    Stop,
    Kill,
}

impl Fault {
    fn apply(self, node: &Node) {
        match self {
            Fault::Stop => node.stop(),
            Fault::Kill => node.kill(),
        }
    }

    fn name(self) -> &'static str {
        match self {
            Fault::Stop => "stop",
            Fault::Kill => "kill -9",
        }
    }
}

/// Waits until no partition of `topic` is led by the broker `dead` (and every
/// partition has a leader), asking the broker `via`, which is up.
async fn wait_led_away(
    b: &KafkaBrokers,
    via: usize,
    topic: &str,
    dead: i32,
    within: Duration,
) -> Option<Vec<Place>> {
    let started = Instant::now();
    loop {
        if let Ok(places) = describe(b, Some(via), topic).await {
            if places.iter().all(|p| p.leader.is_some_and(|l| l != dead)) {
                return Some(places);
            }
        }
        if started.elapsed() > within {
            return None;
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
}

/// Three rounds on the three-broker cluster. `leaders`: each round takes down
/// the broker that leads partition `round` of the out topic (the plan's
/// "the leading broker"); otherwise the brokers in turn. A broker that is down
/// costs the flow at most `LEADER_RECOVERY`, every partition of the topic gets
/// a leader that is not the broker, and nothing is lost.
async fn cluster_rounds(label: &str, fault: Fault, leaders: bool) {
    let _one = EXCLUSIVE.lock().await;
    let b = kafka_brokers();
    assert_eq!(
        b.cluster.len(),
        3,
        "the three-broker cluster is not configured (profile kafka3, or with-kafka.sh --cluster3)"
    );
    let nodes: Vec<Node> = (0..3).map(|i| Node::member(&b, i)).collect();
    let _revive = Revive(nodes.clone());
    let rate = rate_of("TENTAFLOW_BRIDGE_CHAOS_RATE", 1_500);
    let rounds = 3usize;
    let flow = Flow::start(&b, FlowCfg::cluster(&b, rate, 170)).await;
    let ids = node_ids(&b);
    let topics = [flow.k_out.as_str(), flow.k_in.as_str()];
    let mut stable_since = Instant::now();
    for round in 0..rounds {
        // The pump's backoff starts over only for a failure that comes
        // `STABLE_AFTER` after the last one (PLAN-M5-MOSTKI 3.4), so a round
        // sooner than that would begin with the wait the previous one ended on
        // (observed: 9 s, then 26 s and 28 s for rounds 17 s and 20 s apart).
        // The bound of a leader change is for a flow that had been steady.
        tokio::time::sleep_until(
            (stable_since + STABLE_AFTER + Duration::from_secs(5))
                .max(Instant::now() + Duration::from_secs(6))
                .into(),
        )
        .await;
        let leading = describe(&b, Some(0), &flow.k_out)
            .await
            .unwrap_or_else(|e| panic!("{label} round {round}: {e}"));
        let victim = if leaders {
            index_of(
                &b,
                leading[round % PARTS as usize]
                    .leader
                    .expect("the partition has a leader"),
            )
        } else {
            round
        };
        let node = nodes[victim].clone();
        let via = (victim + 1) % 3;
        let started = Instant::now();
        sync(|| fault.apply(&node));
        let gone = started.elapsed();
        // The brokers' own election comes first: a killed broker is noticed at
        // the end of its session timeout, and until then the partitions it
        // led cannot move (the others keep the flow from looking stalled, so
        // "both routes moving" alone would be answered too early). Every
        // partition must be led by a live broker (a leader on the dead one is
        // a stale answer), and then the flow must be back, all within the
        // bound of the plan from the moment the broker was gone.
        let led_away = wait_led_away(&b, via, &flow.k_out, ids[victim], LEADER_RECOVERY).await;
        assert!(
            led_away.is_some(),
            "{label} round {round}: {} was gone and a partition is still led by it after {LEADER_RECOVERY:?}",
            node.label
        );
        let elected = started.elapsed();
        let back = flow
            .recovery(
                LEADER_RECOVERY
                    .saturating_sub(started.elapsed())
                    .max(Duration::from_secs(1)),
            )
            .await;
        eprintln!(
            "[{label} {}] {}: {} took {:.1}s, the brokers elected new leaders {:.1}s after it was gone, both routes running and moving {} after that",
            round + 1,
            fault.name(),
            node.label,
            gone.as_secs_f64(),
            elected.as_secs_f64(),
            back.map_or("never".to_string(), |d| format!("{:.1}s", d.as_secs_f64())),
        );
        assert!(
            back.is_some(),
            "{label} round {round}: not flowing {LEADER_RECOVERY:?} after {} was gone ({:?} after it): {:?}",
            node.label,
            started.elapsed(),
            snapshot_of(&flow.sup, &flow.bridge)
        );
        tokio::time::sleep(Duration::from_secs(3)).await;
        sync(|| node.start());
        assert!(
            wait_serving(&b, Some(via), &topics, Duration::from_secs(180)).await,
            "{label} round {round}: the cluster did not get all replicas in sync after {} came back",
            node.label
        );
        // The bridge still holds its leader-less connection to the broker that
        // came back: it must be flowing with no further help.
        assert!(
            flow.recovery(LEADER_RECOVERY).await.is_some(),
            "{label} round {round}: not flowing after {} came back: {:?}",
            node.label,
            snapshot_of(&flow.sup, &flow.bridge)
        );
        stable_since = Instant::now();
    }
    let done = flow.finish().await;
    // Each round may repeat the undelivered rest of a pump batch once per
    // request whose answer was lost, and the retry round after it.
    judge(label, &done, rounds * 2 * BATCH);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
#[ignore = "needs the Kafka cluster; scripts/bus-bridge-gates.sh (profile kafka3) or with-kafka.sh --cluster3"]
async fn three_brokers_stopping_the_leader_under_traffic_loses_nothing_in_either_direction() {
    cluster_rounds("leader stop", Fault::Stop, true).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
#[ignore = "needs the Kafka cluster; scripts/bus-bridge-gates.sh (profile kafka3) or with-kafka.sh --cluster3"]
async fn three_brokers_kill_9_of_each_broker_in_turn_loses_nothing_in_either_direction() {
    cluster_rounds("kill -9 x3", Fault::Kill, false).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
#[ignore = "needs a Kafka; scripts/bus-bridge-gates.sh or with-kafka.sh"]
async fn one_broker_kill_9_twice_is_survived_by_both_routes_without_a_loss() {
    let _one = EXCLUSIVE.lock().await;
    let b = kafka_brokers();
    let node = Node::single(&b);
    let _revive = Revive(vec![node.clone()]);
    let rate = rate_of("TENTAFLOW_BRIDGE_CHAOS_RATE", 1_500);
    let flow = Flow::start(&b, FlowCfg::single(&b, rate, 90)).await;
    let rounds = 2usize;
    for round in 0..rounds {
        tokio::time::sleep(Duration::from_secs(6)).await;
        sync(|| node.kill());
        // The only broker is away for a while: nothing can be delivered, and
        // the bridge must not give up.
        tokio::time::sleep(Duration::from_secs(4)).await;
        sync(|| node.start());
        let topics = [flow.k_out.as_str(), flow.k_in.as_str()];
        assert!(
            wait_serving(&b, None, &topics, Duration::from_secs(120)).await,
            "round {round}: the broker did not serve its partitions again"
        );
        let back = flow.recovery(WAIT).await;
        eprintln!(
            "[kill -9 x1 {}] both routes running and moving {:?} after the broker served again",
            round + 1,
            back
        );
        assert!(
            back.is_some(),
            "round {round}: not flowing {WAIT:?} after the broker came back: {:?}",
            snapshot_of(&flow.sup, &flow.bridge)
        );
    }
    let done = flow.finish().await;
    judge("kill -9 x1", &done, rounds * 2 * BATCH);
}

// ---------------------------------------------------------------------------
// 3. The broker freezes (docker pause / kill -STOP)
// ---------------------------------------------------------------------------

/// The broker keeps its sockets and answers nothing. The `request_timeout_ms` of
/// the bridge is 3 s and the freeze lasts five times as long: both routes must
/// say `timeout` within one request time (a request that got no answer ends
/// the session of an in route at its first occurrence, `kafka/inbound.rs`,
/// not after three of them), the reconnecting must not pile tasks up, and the
/// flow must resume by itself after the thaw, with the client rebuilt (the
/// reconnect counter moved) and the number of live tasks back where it was.
#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
#[ignore = "needs a Kafka; scripts/bus-bridge-gates.sh or with-kafka.sh"]
async fn one_broker_a_frozen_broker_times_out_rebuilds_the_client_and_resumes_after_the_thaw() {
    const REQUEST_MS: u64 = 3_000;
    const FREEZE: Duration = Duration::from_secs(15);
    let _one = EXCLUSIVE.lock().await;
    let b = kafka_brokers();
    let node = Node::single(&b);
    let _revive = Revive(vec![node.clone()]);
    let rate = rate_of("TENTAFLOW_BRIDGE_CHAOS_RATE", 1_500);
    let mut cfg = FlowCfg::single(&b, rate, 80);
    cfg.request_timeout_ms = Some(REQUEST_MS);
    let flow = Flow::start(&b, cfg).await;
    tokio::time::sleep(Duration::from_secs(8)).await;
    let steady = alive_tasks();
    let reconnects = flow.sup.metrics().bridge_reconnects_total;
    let errors = [
        route_errors(&flow.sup, &flow.bridge, 0),
        route_errors(&flow.sup, &flow.bridge, 1),
    ];

    let frozen = Frozen::new(node.clone());
    let applied = Instant::now();
    let mut noticed = [None, None];
    let mut peak = steady;
    let mut view = String::new();
    let mut changes: Vec<String> = Vec::new();
    while applied.elapsed() < FREEZE {
        let now = flow.glance();
        if now != view {
            changes.push(format!("{:.1}s {now}", applied.elapsed().as_secs_f64()));
            view = now;
        }
        for (i, slot) in noticed.iter_mut().enumerate() {
            if slot.is_none()
                && route_errors(&flow.sup, &flow.bridge, i) > errors[i]
                && route_error_code(&flow.sup, &flow.bridge, i).as_deref() == Some("timeout")
            {
                *slot = Some(applied.elapsed());
            }
        }
        peak = peak.max(alive_tasks());
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    // The out route says it after one request time (the produce). The in
    // route used to wait for the third failed fetch of a partition in a row
    // (about 3 x 3.5 s plus pauses of 0.5 s and 1.5 s); an unanswered request
    // now ends its session at the first, because a limit that ran out has
    // been waited for already and the default of it is 30 s. The produce that
    // got no answer takes its broker connection down with it, and that can
    // end the fetch in flight with `closed` first: one strike, a pause of
    // 0.5 s, and then the fetch that is not answered (request time plus the
    // long poll of 500 ms).
    eprintln!(
        "[frozen broker] what the routes said: {}",
        changes.join(" | ")
    );
    let out_bound = Duration::from_millis(REQUEST_MS + 500) + Duration::from_secs(2);
    let in_bound = Duration::from_millis(REQUEST_MS)
        + Duration::from_millis(500)
        + Duration::from_millis(REQUEST_MS + 500)
        + Duration::from_secs(2);
    let bounds = [out_bound, in_bound];
    eprintln!(
        "[frozen broker] {FREEZE:?} frozen, request timeout {REQUEST_MS} ms: out said timeout after {:?}, in after {:?} (bounds {out_bound:?} and {in_bound:?}); tasks {steady} -> peak {peak}",
        noticed[0], noticed[1]
    );
    drop(frozen);
    let back = flow.recovery(AFTER_FREEZE).await;
    let rebuilt = flow.sup.metrics().bridge_reconnects_total - reconnects;
    eprintln!("[frozen broker] thawed, both routes running and moving after {back:?}; connections dropped for a rebuild: {rebuilt}");
    for (i, n) in noticed.iter().enumerate() {
        assert!(
            n.is_some_and(|n| n <= bounds[i]),
            "route {i} did not say timeout within {:?} of the freeze (after {n:?}): {:?}",
            bounds[i],
            snapshot_of(&flow.sup, &flow.bridge)
        );
    }
    assert!(
        back.is_some(),
        "not flowing {AFTER_FREEZE:?} after the thaw: {:?}",
        snapshot_of(&flow.sup, &flow.bridge)
    );
    // The in route's session ended with a `timeout` of its own route, which
    // costs the connection nothing; the connection is rebuilt because what
    // the routes do next (the metadata question that opens the session
    // again, the produce's lookup of its leader) is a question of the whole
    // cluster that gets no answer either (`Connection::lookup_timed_out`).
    assert!(rebuilt > 0, "the client was never rebuilt");
    // Reconnecting against a broker that never answers must not leave a task
    // behind for every attempt: the count stays near where it was while the
    // broker was frozen, and returns there after the thaw.
    assert!(
        peak <= steady + 60,
        "the live tasks grew from {steady} to {peak} during the freeze"
    );
    assert!(
        wait_until(Duration::from_secs(40), || alive_tasks() <= steady + 10).await,
        "{} live tasks 40 s after the thaw, {steady} before the freeze: something hangs",
        alive_tasks()
    );
    let done = flow.finish().await;
    // The requests of the freeze are answered late, after the thaw: one batch
    // for each request time that passed.
    let rounds = (FREEZE.as_millis() / u128::from(REQUEST_MS)) as usize + 2;
    judge("frozen broker", &done, rounds * BATCH);
}

// ---------------------------------------------------------------------------
// 4. The login is revoked in the middle of a run
// ---------------------------------------------------------------------------

/// Deletes the SCRAM credentials of the bridge's user (and puts them back when
/// it goes out of scope, also on a panic).
struct RevokedScram(KafkaBrokers);

impl RevokedScram {
    fn revoke(b: &KafkaBrokers) -> RevokedScram {
        cli_sync(
            b,
            None,
            "kafka-configs",
            &[
                "--alter",
                "--delete-config",
                "SCRAM-SHA-256",
                "--entity-type",
                "users",
                "--entity-name",
                &b.user,
            ],
        )
        .unwrap_or_else(|e| panic!("revoking the login: {e}"));
        RevokedScram(b.clone())
    }

    fn restore(&self) {
        let b = &self.0;
        let _ = cli_sync(
            b,
            None,
            "kafka-configs",
            &[
                "--alter",
                "--add-config",
                &format!("SCRAM-SHA-256=[password={}]", b.pass),
                "--entity-type",
                "users",
                "--entity-name",
                &b.user,
            ],
        );
    }
}

impl Drop for RevokedScram {
    fn drop(&mut self) {
        self.restore();
    }
}

/// Where the SCRAM scenarios connect: the PROXIED listener (docker, so toxiproxy
/// can cut the connections) or the SASL listener.
fn scram_cfg(b: &KafkaBrokers, rate: u64, seconds: u64) -> FlowCfg {
    let addr = b
        .proxy
        .clone()
        .unwrap_or_else(|| KafkaBrokers::need("sasl", &b.sasl).clone());
    FlowCfg {
        bridge_hosts: vec![addr],
        mechanism: "scram_sha_256",
        ..FlowCfg::single(b, rate, seconds)
    }
}

/// Ends every connection of the bridge: toxiproxy drops them when there is a
/// proxy, otherwise the broker is killed and started again.
async fn cut_connections(b: &KafkaBrokers, node: &Node) {
    if b.proxy.is_some() && b.toxiproxy_api.is_some() {
        let proxy = Toxiproxy::kafka(b);
        proxy.clear().await;
        proxy.enable(false).await;
        tokio::time::sleep(Duration::from_millis(500)).await;
        proxy.enable(true).await;
    } else {
        let node = node.clone();
        sync(|| {
            node.kill();
            node.start();
        });
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
#[ignore = "needs a Kafka; scripts/bus-bridge-gates.sh or with-kafka.sh"]
async fn one_broker_a_revoked_login_is_noticed_at_the_next_connection_and_pauses_the_bridge() {
    let _one = EXCLUSIVE.lock().await;
    let b = kafka_brokers();
    let node = Node::single(&b);
    let _revive = Revive(vec![node.clone()]);
    let rate = rate_of("TENTAFLOW_BRIDGE_CHAOS_RATE", 1_500);
    let flow = Flow::start(&b, scram_cfg(&b, rate, 80)).await;
    tokio::time::sleep(Duration::from_secs(6)).await;

    let revoked = RevokedScram::revoke(&b);
    // The connections that exist are not asked again: both routes go on.
    assert!(
        flow.moves(0, 300, Duration::from_secs(15)).await
            && flow.moves(1, 300, Duration::from_secs(15)).await,
        "the established connections stopped when the login was revoked: {:?}",
        snapshot_of(&flow.sup, &flow.bridge)
    );
    eprintln!("[revoked login] credentials deleted; the open connections still carry traffic");

    // A new connection has to log in again: that is where it ends.
    cut_connections(&b, &node).await;
    let refused = wait_until(Duration::from_secs(120), || {
        route_state(&flow.sup, &flow.bridge, 0) == Some(BridgeState::AccessRefused)
            && route_state(&flow.sup, &flow.bridge, 1) == Some(BridgeState::AccessRefused)
    })
    .await;
    assert!(
        refused,
        "both routes should say access_refused: {:?}",
        snapshot_of(&flow.sup, &flow.bridge)
    );
    for i in 0..2 {
        assert_eq!(
            route_error_code(&flow.sup, &flow.bridge, i).as_deref(),
            Some("auth_refused"),
            "route {i}"
        );
    }
    // Paused: nothing reaches the broker, and the state stays.
    let wire = flow.tap.as_ref().map_or(0, KafkaTap::len);
    tokio::time::sleep(Duration::from_secs(8)).await;
    assert_eq!(
        flow.tap.as_ref().map_or(0, KafkaTap::len),
        wire,
        "the out route wrote while the access was refused"
    );
    for i in 0..2 {
        assert_eq!(
            route_state(&flow.sup, &flow.bridge, i),
            Some(BridgeState::AccessRefused),
            "route {i} left the pause by itself: {:?}",
            snapshot_of(&flow.sup, &flow.bridge)
        );
    }
    eprintln!("[revoked login] both routes access_refused, nothing written for 8 s");

    // The operator fixes the login at the broker and gives the bridge the secret again.
    revoked.restore();
    flow.rig.set_secret(&flow.bridge, "password", &b.pass);
    let back = flow.recovery(WAIT).await;
    eprintln!("[revoked login] credentials back, both routes running and moving after {back:?}");
    assert!(
        back.is_some(),
        "not flowing {WAIT:?} after the login was back: {:?}",
        snapshot_of(&flow.sup, &flow.bridge)
    );
    drop(revoked);
    let done = flow.finish().await;
    judge("revoked login", &done, 3 * BATCH);
}

// ---------------------------------------------------------------------------
// 4b. An ACL is taken away
// ---------------------------------------------------------------------------

async fn acl(b: &KafkaBrokers, add: bool, operation: &str, topic: &str) {
    let principal = format!("User:{}", b.user);
    cli_ok(
        b,
        None,
        "kafka-acls",
        &[
            if add { "--add" } else { "--remove" },
            "--force",
            "--deny-principal",
            &principal,
            "--operation",
            operation,
            "--topic",
            topic,
        ],
    )
    .await;
}

/// Removes the deny ACL again when it goes out of scope.
struct Denied {
    b: KafkaBrokers,
    operation: &'static str,
    topic: String,
    lifted: bool,
}

impl Denied {
    fn lift(&mut self) {
        if std::mem::replace(&mut self.lifted, true) {
            return;
        }
        let principal = format!("User:{}", self.b.user);
        let _ = cli_sync(
            &self.b,
            None,
            "kafka-acls",
            &[
                "--remove",
                "--force",
                "--deny-principal",
                &principal,
                "--operation",
                self.operation,
                "--topic",
                &self.topic,
            ],
        );
    }
}

impl Drop for Denied {
    fn drop(&mut self) {
        self.lift();
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
#[ignore = "needs a Kafka; scripts/bus-bridge-gates.sh or with-kafka.sh"]
async fn one_broker_a_revoked_acl_stops_the_route_it_concerns_and_the_other_one_flows() {
    let _one = EXCLUSIVE.lock().await;
    let b = kafka_brokers();
    let node = Node::single(&b);
    let _revive = Revive(vec![node.clone()]);
    let rate = rate_of("TENTAFLOW_BRIDGE_CHAOS_RATE", 1_500);
    let flow = Flow::start(&b, scram_cfg(&b, rate, 90)).await;
    tokio::time::sleep(Duration::from_secs(6)).await;

    // (the operation taken away, the topic, the route that must stop, the other one)
    let rounds: [(&'static str, String, usize, usize); 2] = [
        ("Write", flow.k_out.clone(), 0, 1),
        ("Read", flow.k_in.clone(), 1, 0),
    ];
    for (operation, topic, stopped, flowing) in rounds {
        acl(&b, true, operation, &topic).await;
        let mut guard = Denied {
            b: b.clone(),
            operation,
            topic: topic.clone(),
            lifted: false,
        };
        let started = Instant::now();
        let said = wait_until(Duration::from_secs(40), || {
            route_error_code(&flow.sup, &flow.bridge, stopped).as_deref()
                == Some("topic_not_authorized")
        })
        .await;
        eprintln!(
            "[revoked acl {operation}] route {stopped} said topic_not_authorized after {:.1}s ({said})",
            started.elapsed().as_secs_f64()
        );
        assert!(
            said,
            "route {stopped} never said topic_not_authorized: {:?}",
            snapshot_of(&flow.sup, &flow.bridge)
        );
        // The other route flows, and the login is not suspected.
        assert!(
            flow.moves(flowing, 600, Duration::from_secs(20)).await
                && route_state(&flow.sup, &flow.bridge, flowing) == Some(BridgeState::Running),
            "route {flowing} stopped with route {stopped}'s ACL: {:?}",
            snapshot_of(&flow.sup, &flow.bridge)
        );
        for i in 0..2 {
            assert_ne!(
                route_state(&flow.sup, &flow.bridge, i),
                Some(BridgeState::AccessRefused),
                "an ACL is not a login: route {i}"
            );
        }
        assert_ne!(
            snapshot_of(&flow.sup, &flow.bridge).unwrap().state,
            BridgeState::AccessRefused
        );
        // The right is back: the route resumes by itself and keeps its backlog.
        guard.lift();
        let back = flow.recovery(WAIT).await;
        eprintln!(
            "[revoked acl {operation}] right back, both routes running and moving after {back:?}"
        );
        assert!(
            back.is_some(),
            "not flowing {WAIT:?} after the {operation} right came back: {:?}",
            snapshot_of(&flow.sup, &flow.bridge)
        );
        tokio::time::sleep(Duration::from_secs(3)).await;
    }
    let done = flow.finish().await;
    judge("revoked acl", &done, 4 * BATCH);
}

// ---------------------------------------------------------------------------
// 5. A topic is deleted under a route
// ---------------------------------------------------------------------------

async fn wait_topic_gone(b: &KafkaBrokers, topic: &str) {
    let started = Instant::now();
    while b.topic_names().await.iter().any(|t| t == topic) {
        assert!(
            started.elapsed() < Duration::from_secs(60),
            "{topic} was not deleted in 60 s"
        );
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
#[ignore = "needs a Kafka; scripts/bus-bridge-gates.sh or with-kafka.sh"]
async fn one_broker_the_topic_deleted_under_the_out_route_stops_that_route_only() {
    let _one = EXCLUSIVE.lock().await;
    let b = kafka_brokers();
    let rate = rate_of("TENTAFLOW_BRIDGE_CHAOS_RATE", 1_500);
    let mut cfg = FlowCfg::single(&b, rate, 60);
    cfg.tap = false;
    let flow = Flow::start(&b, cfg).await;
    tokio::time::sleep(Duration::from_secs(6)).await;
    delete_topic(&b, None, &flow.k_out).await;
    wait_topic_gone(&b, &flow.k_out).await;
    let deleted = Instant::now();
    let said = wait_until(Duration::from_secs(40), || {
        route_error_code(&flow.sup, &flow.bridge, 0).as_deref() == Some("topic_not_found")
    })
    .await;
    eprintln!(
        "[out topic deleted] out said topic_not_found after {:.1}s ({said})",
        deleted.elapsed().as_secs_f64()
    );
    assert!(
        said,
        "the out route never said topic_not_found: {:?}",
        snapshot_of(&flow.sup, &flow.bridge)
    );
    // The in route runs for as long as the fault lasts.
    assert!(
        flow.moves(1, 1_000, Duration::from_secs(20)).await
            && route_state(&flow.sup, &flow.bridge, 1) == Some(BridgeState::Running),
        "the in route stopped with the out route's topic: {:?}",
        snapshot_of(&flow.sup, &flow.bridge)
    );
    let delivered = route_msgs(&flow.sup, &flow.bridge, 0);
    // The topic is made again (empty): the route resumes by itself and sends
    // what it held back, in order.
    create_topic(&b, None, false, &flow.k_out, None, &[]).await;
    let back = flow.recovery(Duration::from_secs(90)).await;
    eprintln!(
        "[out topic deleted] topic made again, both routes running and moving after {back:?}"
    );
    assert!(
        back.is_some(),
        "not flowing after the topic was made again: {:?}",
        snapshot_of(&flow.sup, &flow.bridge)
    );
    let hosts = flow.helper_hosts.clone();
    let (k_out, k_in) = (flow.k_out.clone(), flow.k_in.clone());
    let per_partition = flow.per_partition;
    // What went to the topic before it was deleted is gone with it (the
    // broker's rule). What the route sent to the new one must be a gap-free
    // run of every partition up to the last message, in order. Without a tap
    // the scenario waits for the last message of every partition itself.
    let ends_at_the_last = |lists: &[Vec<u64>]| {
        lists
            .iter()
            .all(|l| l.last().is_some_and(|last| *last == per_partition - 1))
    };
    let started = Instant::now();
    while started.elapsed() < Duration::from_secs(180) {
        if let Ok(lists) = read_sequences(&hosts, &k_out).await {
            if ends_at_the_last(&lists) {
                break;
            }
        }
        tokio::time::sleep(Duration::from_secs(2)).await;
    }
    let finished = flow.finish_with(false).await;
    // The last read may predate the last repeats.
    let lists = read_sequences(&hosts, &k_out)
        .await
        .expect("read the new topic");
    for (p, list) in lists.iter().enumerate() {
        assert!(!list.is_empty(), "partition {p} of the new topic is empty");
        let mut seen = std::collections::BTreeSet::new();
        let mut last = None;
        for seq in list {
            if seen.insert(*seq) {
                if let Some(previous) = last {
                    assert!(
                        *seq > previous,
                        "partition {p}: {seq} came after {previous}"
                    );
                }
                last = Some(*seq);
            }
        }
        let (first, end) = (*seen.first().unwrap(), *seen.last().unwrap());
        assert_eq!(
            end,
            per_partition - 1,
            "partition {p} does not end at the last message"
        );
        assert_eq!(
            seen.len() as u64,
            end - first + 1,
            "partition {p} has a hole between {first} and {end}"
        );
        eprintln!(
            "[out topic deleted] partition {p}: {first}..={end} in the new topic ({} records, {} repeated); {delivered} messages were delivered before the deletion was seen",
            list.len(),
            list.len() - seen.len()
        );
        assert!(
            list.len() - seen.len() <= 2 * BATCH,
            "partition {p}: too many repeats"
        );
    }
    for topic in [k_out, k_in] {
        let _ = cli(
            &b,
            None,
            "kafka-topics",
            vec!["--delete".into(), "--topic".into(), topic],
        )
        .await;
    }
    judge("out topic deleted", &finished, 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
#[ignore = "needs a Kafka; scripts/bus-bridge-gates.sh or with-kafka.sh"]
async fn one_broker_the_topic_deleted_under_the_in_route_stops_that_route_only() {
    let _one = EXCLUSIVE.lock().await;
    let b = kafka_brokers();
    let rate = rate_of("TENTAFLOW_BRIDGE_CHAOS_RATE", 1_500);
    let mut flow = Flow::start(&b, FlowCfg::single(&b, rate, 60)).await;
    tokio::time::sleep(Duration::from_secs(8)).await;
    // The feeder waits while the topic is away (it would write to nothing).
    flow.paused.store(true, Ordering::Relaxed);
    tokio::time::sleep(Duration::from_secs(1)).await;
    delete_topic(&b, None, &flow.k_in).await;
    wait_topic_gone(&b, &flow.k_in).await;
    let deleted = Instant::now();
    let said = wait_until(Duration::from_secs(40), || {
        route_error_code(&flow.sup, &flow.bridge, 1).as_deref() == Some("topic_not_found")
    })
    .await;
    eprintln!(
        "[in topic deleted] in said topic_not_found after {:.1}s ({said})",
        deleted.elapsed().as_secs_f64()
    );
    assert!(
        said,
        "the in route never said topic_not_found: {:?}",
        snapshot_of(&flow.sup, &flow.bridge)
    );
    // The out route runs for as long as the fault lasts.
    assert!(
        flow.moves(0, 1_000, Duration::from_secs(20)).await
            && route_state(&flow.sup, &flow.bridge, 0) == Some(BridgeState::Running),
        "the out route stopped with the in route's topic: {:?}",
        snapshot_of(&flow.sup, &flow.bridge)
    );
    // The topic is made again: it is a different topic with the same name, and
    // the route says so (K4: `source_reset`) instead of reading it as if it
    // were the old one. The out route is not touched.
    create_topic(&b, None, false, &flow.k_in, None, &[]).await;
    flow.paused.store(false, Ordering::Relaxed);
    let reset = wait_until(Duration::from_secs(90), || {
        route_error_code(&flow.sup, &flow.bridge, 1).as_deref() == Some("source_reset")
    })
    .await;
    assert!(
        reset,
        "the in route did not say source_reset for the topic made again: {:?}",
        snapshot_of(&flow.sup, &flow.bridge)
    );
    assert!(
        flow.moves(0, 500, Duration::from_secs(20)).await,
        "the out route stopped when the in topic was made again: {:?}",
        snapshot_of(&flow.sup, &flow.bridge)
    );
    // The out route finishes its work; the in route holds what it had taken
    // in before the deletion: a gap-free run from 0 of each partition, nothing
    // twice and nothing of the new topic.
    (&mut flow.out_task).await.expect("out generator");
    let wire_ok = wait_until(Duration::from_secs(120), || {
        let ids = flow.tap.as_ref().map(KafkaTap::ids).unwrap_or_default();
        quality(&ids, PARTS, flow.per_partition).lost.is_empty()
    })
    .await;
    assert!(
        wire_ok,
        "the out route did not deliver everything: {:?}",
        snapshot_of(&flow.sup, &flow.bridge)
    );
    let wire = quality(
        &flow.tap.as_ref().map(KafkaTap::ids).unwrap_or_default(),
        PARTS,
        flow.per_partition,
    );
    assert_eq!(wire.order_violations, 0, "{:?}", wire.order_examples);
    let ids = flow.rig.ids_of(&flow.in_topic);
    let mut by_partition: BTreeMap<u32, std::collections::BTreeSet<u64>> = BTreeMap::new();
    for (p, seq) in &ids {
        by_partition.entry(*p).or_default().insert(*seq);
    }
    let unique: usize = by_partition.values().map(|s| s.len()).sum();
    assert_eq!(unique, ids.len(), "an in record is in the topic twice");
    for (p, seqs) in &by_partition {
        let mut missing = Vec::new();
        let mut expected = 0u64;
        for &seq in seqs {
            if seq > expected {
                missing.push(expected..seq);
            }
            expected = seq + 1;
        }
        eprintln!(
            "[in topic deleted] partition {p}: {} records, missing {missing:?}",
            seqs.len()
        );
        assert_eq!(
            seqs.len() as u64,
            seqs.last().unwrap() + 1,
            "partition {p} of the in topic has a hole"
        );
    }
    eprintln!(
        "[in topic deleted] the in topic holds {} records from the old topic, {} of {} written to the new one were not read",
        ids.len(),
        flow.per_partition * u64::from(PARTS) - ids.len() as u64,
        flow.per_partition * u64::from(PARTS)
    );
    flow.in_task.abort();
    flow.sup.close(Duration::from_secs(5)).await;
    for topic in [&flow.k_out, &flow.k_in] {
        let _ = cli(
            &b,
            None,
            "kafka-topics",
            vec!["--delete".into(), "--topic".into(), topic.clone()],
        )
        .await;
    }
}

// ---------------------------------------------------------------------------
// 6. toxiproxy on the PROXIED listener: slow and cut connections
// ---------------------------------------------------------------------------

/// Runs 40 s of traffic through the proxy with `apply` in force from second 8
/// for `window`, then checks the quality rules. `cuts`: the fault ends
/// connections, so both routes must have recorded an error (a fault that left
/// no trace would make the scenario a pass for nothing); without it, none may.
async fn through_the_proxy(
    label: &str,
    rate: u64,
    cuts: bool,
    wire_dups: usize,
    apply: impl FnOnce(
        &Toxiproxy,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send + '_>>,
    window: Duration,
) {
    let _one = EXCLUSIVE.lock().await;
    let b = kafka_brokers();
    if b.proxy.is_none() || b.toxiproxy_api.is_none() {
        eprintln!(
            "[{label}] SKIPPED: no toxiproxy (the Mac stack has none; the gate runs it on docker)"
        );
        return;
    }
    let proxy = Toxiproxy::kafka(&b);
    proxy.clear().await;
    let flow = Flow::start(&b, scram_cfg(&b, rate, 40)).await;
    tokio::time::sleep(Duration::from_secs(8)).await;
    let errors_before = (
        route_errors(&flow.sup, &flow.bridge, 0),
        route_errors(&flow.sup, &flow.bridge, 1),
    );
    apply(&proxy).await;
    tokio::time::sleep(window).await;
    let errors = (
        route_errors(&flow.sup, &flow.bridge, 0) - errors_before.0,
        route_errors(&flow.sup, &flow.bridge, 1) - errors_before.1,
    );
    proxy.clear().await;
    let back = flow.recovery(WAIT).await;
    eprintln!(
        "[{label}] route errors during the fault: out {}, in {}; fault lifted, both routes running and moving again after {back:?}",
        errors.0, errors.1
    );
    if cuts {
        assert!(
            errors.0 > 0 && errors.1 > 0,
            "{label}: the fault left no error on a route (out {}, in {})",
            errors.0,
            errors.1
        );
    }
    assert!(
        back.is_some(),
        "{label}: not flowing {WAIT:?} after the fault went away: {:?}",
        snapshot_of(&flow.sup, &flow.bridge)
    );
    let done = flow.finish().await;
    judge(label, &done, wire_dups);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
#[ignore = "needs toxiproxy; scripts/bus-bridge-gates.sh"]
async fn one_broker_200_ms_of_latency_in_both_directions_loses_nothing_and_repeats_nothing() {
    through_the_proxy(
        "latency 200 ms",
        1_500,
        false,
        // No connection is lost: nothing may be sent twice.
        0,
        |p| {
            Box::pin(async move {
                p.add(
                    "lat-down",
                    "latency",
                    "downstream",
                    1.0,
                    json!({"latency": 200, "jitter": 20}),
                )
                .await;
                p.add(
                    "lat-up",
                    "latency",
                    "upstream",
                    1.0,
                    json!({"latency": 200, "jitter": 20}),
                )
                .await;
            })
        },
        Duration::from_secs(12),
    )
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
#[ignore = "needs toxiproxy; scripts/bus-bridge-gates.sh"]
async fn one_broker_connection_resets_on_the_proxied_listener_lose_nothing_and_the_bridge_comes_back(
) {
    // Every connection made in the window is reset by the proxy, so the bridge
    // reconnects and is reset again for the whole window; the connection it
    // holds when the toxic arrives is reset by the toxic's first byte.
    through_the_proxy(
        "reset_peer",
        1_500,
        true,
        8 * BATCH,
        |p| {
            Box::pin(async move {
                p.add(
                    "reset",
                    "reset_peer",
                    "downstream",
                    1.0,
                    json!({"timeout": 0}),
                )
                .await;
            })
        },
        Duration::from_secs(5),
    )
    .await;
}

// ---------------------------------------------------------------------------
// 7. One partition's produce times out: what does it cost the in route?
// ---------------------------------------------------------------------------
// The K3 notes left this open: after a produce of one partition ran out of time
// the pump drops the connection of the whole bridge, which the in route shares.
// The topics here are pinned so that the broker which is frozen leads exactly
// one partition of the out topic (replication factor 1) and nothing of the in
// topic, and it is the first of the bridge's bootstrap hosts (the worst case
// for a reconnect). The scenario measures what the in route does during the
// freeze: how many messages it moves, how many errors and reconnects it has.

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
#[ignore = "needs the Kafka cluster; scripts/bus-bridge-gates.sh (profile kafka3) or with-kafka.sh --cluster3"]
async fn three_brokers_a_produce_timeout_of_one_partition_leaves_the_in_route_flowing() {
    const REQUEST_MS: u64 = 3_000;
    const FREEZE: Duration = Duration::from_secs(21);
    let _one = EXCLUSIVE.lock().await;
    let b = kafka_brokers();
    assert_eq!(
        b.cluster.len(),
        3,
        "the three-broker cluster is not configured"
    );
    let nodes: Vec<Node> = (0..3).map(|i| Node::member(&b, i)).collect();
    let _revive = Revive(nodes.clone());
    let rate = rate_of("TENTAFLOW_BRIDGE_CHAOS_RATE", 1_500);
    let mut cfg = FlowCfg::cluster(&b, rate, 90);
    cfg.isolated = true;
    cfg.request_timeout_ms = Some(REQUEST_MS);
    // The foreign clients bootstrap from the brokers that stay up.
    cfg.helper_hosts = Some(hostports(&b.cluster[1..]));
    let flow = Flow::start(&b, cfg).await;
    tokio::time::sleep(Duration::from_secs(8)).await;

    let in0 = flow.rig.count(&flow.in_topic);
    let reconnects0 = flow.sup.metrics().bridge_reconnects_total;
    let in_errors0 = route_errors(&flow.sup, &flow.bridge, 1);
    let out_errors0 = route_errors(&flow.sup, &flow.bridge, 0);
    let out0 = route_msgs(&flow.sup, &flow.bridge, 0);

    // Broker 1 leads partition 0 of the out topic and nothing else the bridge uses.
    let frozen = Frozen::new(nodes[0].clone());
    let applied = Instant::now();
    let mut worst_gap = Duration::ZERO;
    let mut last_in = flow.rig.count(&flow.in_topic);
    let mut last_move = Instant::now();
    while applied.elapsed() < FREEZE {
        tokio::time::sleep(Duration::from_millis(100)).await;
        let now = flow.rig.count(&flow.in_topic);
        if now > last_in {
            worst_gap = worst_gap.max(last_move.elapsed());
            last_in = now;
            last_move = Instant::now();
        }
    }
    worst_gap = worst_gap.max(last_move.elapsed());
    let in_moved = flow.rig.count(&flow.in_topic) - in0;
    let expected = rate * FREEZE.as_secs();
    let reconnects = flow.sup.metrics().bridge_reconnects_total - reconnects0;
    let in_errors = route_errors(&flow.sup, &flow.bridge, 1) - in_errors0;
    let out_errors = route_errors(&flow.sup, &flow.bridge, 0) - out_errors0;
    let out_moved = route_msgs(&flow.sup, &flow.bridge, 0) - out0;
    eprintln!(
        "[one partition frozen] {FREEZE:?} with broker 1 frozen (request timeout {REQUEST_MS} ms): in moved {in_moved} of ~{expected} fed (longest silence {:.1}s), in errors {in_errors}, out errors {out_errors}, out delivered {out_moved}, connections dropped {reconnects}",
        worst_gap.as_secs_f64()
    );
    drop(frozen);
    let back = flow.recovery(AFTER_FREEZE).await;
    eprintln!("[one partition frozen] thawed, both routes running and moving after {back:?}");
    if back.is_none() {
        eprintln!(
            "out topic: {:?}\nin topic: {:?}",
            describe(&b, Some(1), &flow.k_out).await,
            describe(&b, Some(1), &flow.k_in).await
        );
    }
    assert!(
        back.is_some(),
        "not flowing {AFTER_FREEZE:?} after the thaw: {:?}",
        snapshot_of(&flow.sup, &flow.bridge)
    );
    // The in route has nothing to do with the frozen broker: it must keep
    // taking in what the feeder writes, without a pause of the length of a
    // request, and without being cut by the out route's timeouts.
    assert!(
        in_moved * 10 >= expected * 8,
        "the in route moved {in_moved} of ~{expected} while an unrelated partition was frozen"
    );
    assert!(
        worst_gap < Duration::from_millis(REQUEST_MS),
        "the in route was silent for {worst_gap:?} (a request takes {REQUEST_MS} ms)"
    );
    assert_eq!(
        reconnects, 0,
        "the bridge connection was dropped {reconnects} times for one partition's timeout"
    );
    let done = flow.finish().await;
    judge(
        "one partition frozen",
        &done,
        (FREEZE.as_millis() / u128::from(REQUEST_MS)) as usize * BATCH + 2 * BATCH,
    );
}

// ---------------------------------------------------------------------------
// 10. An out-only bridge, and the whole cluster stops answering
// ---------------------------------------------------------------------------
// A produce that gets no answer is the fault of its route (`timeout`, route
// scope): the other brokers may answer. A bridge with only an out route has no
// in route whose fetches would show that the cluster itself is silent, so the
// pump has to learn it from the out route's own requests: the lookup of the
// leader, which asks the metadata, gets no answer either and is a fault of the
// connection (`Connection::lookup_timed_out`), the client is rebuilt and the
// bridge says it is reconnecting. Before, every timeout of the out route was a
// route retry and the bridge stayed `running` with a route error for as long
// as the cluster was down.

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
#[ignore = "needs a Kafka; scripts/bus-bridge-gates.sh or with-kafka.sh"]
async fn one_broker_an_out_only_bridge_learns_that_the_whole_cluster_stopped_answering() {
    const REQUEST_MS: u64 = 3_000;
    const CONNECT_MS: u64 = 3_000;
    const FREEZE: Duration = Duration::from_secs(40);
    let _one = EXCLUSIVE.lock().await;
    let b = kafka_brokers();
    let node = Node::single(&b);
    let _revive = Revive(vec![node.clone()]);
    let rig = Arc::new(Rig::new());
    let run = run_id();
    let (out_topic, k_out) = (format!("kchaos.{run}.oo"), format!("tf-chaos-oo-{run}"));
    rig.topic(&out_topic, PARTS);
    create_topic(&b, None, false, &k_out, None, &[]).await;
    let tap = KafkaTap::start(vec![b.plain.hostport()], k_out.clone());
    let def = BridgeDef::kafka(&format!("kco-{run}"), &b, &b.plain, "none")
        .endpoint("request_timeout_ms", json!(REQUEST_MS))
        .endpoint("connect_timeout_ms", json!(CONNECT_MS))
        .route(RouteDef::kafka_out(&out_topic, &k_out));
    let bridge = rig.create_bridge(def);
    rig.set_enabled(&bridge, true);
    let sup = rig.supervisor();
    let _closing = Closing(Some(sup.clone()));
    assert!(
        wait_running(&sup, &bridge, 0, WAIT).await.is_some(),
        "the out route did not start: {:?}",
        snapshot_of(&sup, &bridge)
    );
    let rate = rate_of("TENTAFLOW_BRIDGE_CHAOS_RATE", 1_000);
    let per_partition = rate * 110 / u64::from(PARTS);
    let publisher = publish_out(rig.clone(), out_topic.clone(), per_partition, rate);
    tokio::time::sleep(Duration::from_secs(8)).await;
    let reconnects0 = sup.metrics().bridge_reconnects_total;
    let errors0 = route_errors(&sup, &bridge, 0);

    let frozen = Frozen::new(node.clone());
    let applied = Instant::now();
    let mut route_said_timeout = None;
    let mut rebuilt_after = None;
    let mut state_after = None;
    while applied.elapsed() < FREEZE {
        if route_said_timeout.is_none()
            && route_errors(&sup, &bridge, 0) > errors0
            && route_error_code(&sup, &bridge, 0).as_deref() == Some("timeout")
        {
            route_said_timeout = Some(applied.elapsed());
        }
        if rebuilt_after.is_none() && sup.metrics().bridge_reconnects_total > reconnects0 {
            rebuilt_after = Some(applied.elapsed());
        }
        if state_after.is_none()
            && snapshot_of(&sup, &bridge).is_some_and(|s| s.state == BridgeState::Reconnecting)
        {
            state_after = Some(applied.elapsed());
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    // The first request without an answer costs one request time; the pump's
    // pause, then a lookup that gets no answer (one request time) and the
    // question of the metadata that tells it apart from a silent leader (one
    // more).
    // A produce that got no answer (one request time), the pause of the pump,
    // a produce whose lookup of the leader runs out of time (one request
    // time), and the question about the metadata that gets no answer
    // either (a request time plus a connect time), with slack.
    let bound = Duration::from_millis(REQUEST_MS) * 3
        + Duration::from_millis(CONNECT_MS)
        + Duration::from_secs(8);
    eprintln!(
        "[out-only, cluster frozen] {FREEZE:?} frozen, request timeout {REQUEST_MS} ms: the route said timeout after {route_said_timeout:?}, the connection was rebuilt after {rebuilt_after:?}, the bridge said reconnecting after {state_after:?} (bound {bound:?}); route errors {}",
        route_errors(&sup, &bridge, 0) - errors0
    );
    drop(frozen);
    let thawed = Instant::now();
    let flows_again = {
        let before = tap.len();
        wait_until(AFTER_FREEZE, || {
            route_state(&sup, &bridge, 0) == Some(BridgeState::Running) && tap.len() >= before + 200
        })
        .await
    };
    eprintln!(
        "[out-only, cluster frozen] thawed, running and moving again after {:?} ({flows_again})",
        thawed.elapsed()
    );
    assert!(
        rebuilt_after.is_some_and(|after| after <= bound),
        "the bridge did not rebuild its connection within {bound:?} of the freeze (after {rebuilt_after:?}): {:?}",
        snapshot_of(&sup, &bridge)
    );
    assert!(
        state_after.is_some_and(|after| after <= bound),
        "the bridge did not say reconnecting within {bound:?} (after {state_after:?}): {:?}",
        snapshot_of(&sup, &bridge)
    );
    assert!(
        flows_again,
        "not flowing {AFTER_FREEZE:?} after the thaw: {:?}",
        snapshot_of(&sup, &bridge)
    );
    publisher.await.expect("publisher");
    let total = per_partition * u64::from(PARTS);
    assert!(
        wait_until(Duration::from_secs(120), || {
            tap.len() as u64 >= total && quality(&tap.ids(), PARTS, per_partition).lost.is_empty()
        })
        .await,
        "the out topic did not get everything: {} of {total}",
        tap.len()
    );
    tokio::time::sleep(Duration::from_secs(3)).await;
    let wire = quality(&tap.ids(), PARTS, per_partition);
    eprintln!(
        "[out-only, cluster frozen] wire: total={} unique={} dup={} lost={} order_violations={}",
        wire.total,
        wire.unique,
        wire.duplicates,
        wire.lost.len(),
        wire.order_violations
    );
    assert_eq!(wire.order_violations, 0, "{:?}", wire.order_examples);
    let rounds = (FREEZE.as_millis() / u128::from(REQUEST_MS)) as usize + 2;
    assert!(
        wire.duplicates <= rounds * BATCH,
        "{} out duplicates, bound {}",
        wire.duplicates,
        rounds * BATCH
    );
    sup.close(Duration::from_secs(5)).await;
    delete_topic(&b, None, &k_out).await;
}

// ---------------------------------------------------------------------------
// 11. A rolling restart: one broker after the other, about every 15 s
// ---------------------------------------------------------------------------
// The pump backoff starts over only for a failure that comes `STABLE_AFTER`
// (30 s) after the last one, so failures that come more often add up: the wait
// grows to its cap (60 s, plus 20 % of jitter) and the flow, back at once at
// the broker, waits for the pump. The other scenarios separate their rounds by
// more than `STABLE_AFTER` and cannot show it. Here each broker is stopped
// (planned) and started again, the next one 15 s after the previous restart
// began (or 3 s after it ended, when that took longer), and the flow is
// watched all the time. The bound is explicit: after the last broker listens
// again, and the cluster has all replicas in sync, both routes run and move
// within `ROLLING_RECOVERY`, which is the cap of the backoff with its jitter
// and a margin.

/// How long after the last restarted broker listens both routes may take to
/// move again: the cap of the backoff (60 s) plus its jitter (20 %), with
/// room for the replicas to catch up.
const ROLLING_RECOVERY: Duration = Duration::from_secs(90);

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
#[ignore = "needs the Kafka cluster; scripts/bus-bridge-gates.sh (profile kafka3) or with-kafka.sh --cluster3"]
async fn three_brokers_a_rolling_restart_every_15_seconds_is_ridden_out_within_the_bound() {
    const PERIOD: Duration = Duration::from_secs(15);
    let _one = EXCLUSIVE.lock().await;
    let b = kafka_brokers();
    assert_eq!(
        b.cluster.len(),
        3,
        "the three-broker cluster is not configured"
    );
    let nodes: Vec<Node> = (0..3).map(|i| Node::member(&b, i)).collect();
    let _revive = Revive(nodes.clone());
    let rate = rate_of("TENTAFLOW_BRIDGE_CHAOS_RATE", 1_500);
    let rounds = rate_of("TENTAFLOW_BRIDGE_CHAOS_ROUNDS", 4) as usize;
    let flow = Flow::start(&b, FlowCfg::cluster(&b, rate, 60 * rounds as u64 + 60)).await;
    let topics = [flow.k_out.as_str(), flow.k_in.as_str()];
    tokio::time::sleep(Duration::from_secs(8)).await;
    let reconnects0 = flow.sup.metrics().bridge_reconnects_total;
    let errors0 = (
        route_errors(&flow.sup, &flow.bridge, 0),
        route_errors(&flow.sup, &flow.bridge, 1),
    );
    let mut watch = Silence::new(&flow);
    let mut last_up = Instant::now();
    for round in 0..rounds {
        let node = nodes[round % 3].clone();
        let began = Instant::now();
        let restart = tokio::task::spawn_blocking({
            let node = node.clone();
            move || {
                node.stop();
                node.start();
            }
        });
        while !restart.is_finished() {
            watch.sample(&flow);
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        restart.await.expect("the restart");
        last_up = Instant::now();
        eprintln!(
            "[rolling restart {}] {} stopped and started in {:.1}s; longest silence of both routes so far {:.1}s; route errors out {} in {}",
            round + 1,
            node.label,
            began.elapsed().as_secs_f64(),
            watch.worst.as_secs_f64(),
            route_errors(&flow.sup, &flow.bridge, 0) - errors0.0,
            route_errors(&flow.sup, &flow.bridge, 1) - errors0.1,
        );
        if round + 1 < rounds {
            let next = (began + PERIOD).max(last_up + Duration::from_secs(3));
            while Instant::now() < next {
                watch.sample(&flow);
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        }
    }
    let serving = wait_serving(&b, Some(0), &topics, Duration::from_secs(180)).await;
    let back = flow.recovery(ROLLING_RECOVERY).await;
    let since_up = last_up.elapsed();
    eprintln!(
        "[rolling restart] {rounds} restarts; replicas in sync again: {serving}; both routes running and moving {:.1}s after the last broker listened (bound {ROLLING_RECOVERY:?}); longest silence {:.1}s; route errors out {} in {}; connections rebuilt {}",
        since_up.as_secs_f64(),
        watch.worst.as_secs_f64(),
        route_errors(&flow.sup, &flow.bridge, 0) - errors0.0,
        route_errors(&flow.sup, &flow.bridge, 1) - errors0.1,
        flow.sup.metrics().bridge_reconnects_total - reconnects0
    );
    assert!(serving, "the cluster did not get all replicas in sync");
    assert!(
        back.is_some() && since_up <= ROLLING_RECOVERY + Duration::from_secs(5),
        "not flowing {ROLLING_RECOVERY:?} after the last restart: {:?}",
        snapshot_of(&flow.sup, &flow.bridge)
    );
    let done = flow.finish().await;
    judge("rolling restart", &done, rounds * 3 * BATCH);
}

/// How long neither route moved a message, the longest time over the run.
struct Silence {
    last_total: u64,
    last_move: Instant,
    worst: Duration,
}

impl Silence {
    fn new(flow: &Flow) -> Silence {
        Silence {
            last_total: flow.mark(0) + flow.mark(1),
            last_move: Instant::now(),
            worst: Duration::ZERO,
        }
    }

    fn sample(&mut self, flow: &Flow) {
        let total = flow.mark(0) + flow.mark(1);
        if total > self.last_total {
            self.worst = self.worst.max(self.last_move.elapsed());
            self.last_total = total;
            self.last_move = Instant::now();
        }
    }
}

// ---------------------------------------------------------------------------
// 8. TentaBus side: the leadership of the target topic moves in a loop
// ---------------------------------------------------------------------------
// The in route writes only while its node leads partition 0 of the target topic
// (14.5). The 3-node cluster of `bridges/three_node.rs` has the target topic
// replicated on all three nodes; the supervisor lives on node A, so the route
// stops whenever A loses the lead and resumes (after the role has been stable for
// a second) when A has it back, from where its cursor says. The marks of the
// stream (K5) must make the replay after every handover write nothing twice.
// What this harness cannot show is the pump on ANOTHER node taking over: one
// process keeps one supervisor per instance id, and the cursor topic of the route
// is not replicated here (plan 18.15, K4 notes, M5-F).

async fn transfer_to(nodes: &[three::TestNode], from: usize, to: usize) -> u32 {
    let (manager, target) = (nodes[from].manager.clone(), nodes[to].id.clone());
    // The new leader's handle and its replicas' progress settle a moment after
    // its role does: asked too early the answer is "no assignment yet".
    for _ in 0..80 {
        let (m, t) = (manager.clone(), target.clone());
        let done = tokio::task::spawn_blocking(move || {
            ReplicationCoordinator::transfer_leader(&*m, three::ORG, three::TOPIC, 0, &t)
        })
        .await
        .expect("transfer task");
        match done {
            Err(tentaflow_core::bus::ReplError::NoAssignment { .. })
            | Err(tentaflow_core::bus::ReplError::NotAReplica { .. })
            | Err(tentaflow_core::bus::ReplError::TransferTargetBehind { .. }) => {
                tokio::time::sleep(Duration::from_millis(100)).await
            }
            Ok(epoch) => return epoch,
            Err(e) => panic!("transfer {} -> {}: {e:?}", nodes[from].id, nodes[to].id),
        }
    }
    panic!("the transfer to {target} kept being refused");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
#[ignore = "needs a Kafka; scripts/bus-bridge-gates.sh or with-kafka.sh"]
async fn tentabus_leadership_moves_round_the_cluster_during_an_in_route_and_nothing_is_lost_or_repeated(
) {
    let _one = EXCLUSIVE.lock().await;
    let b = kafka_brokers();
    let (nodes, _ledger, _registry) =
        three::build_cluster(1, tentaflow_core::bus::topics::Acks::Quorum).await;
    assert!(
        three::wait_for_hello_handshake(&nodes, 1, Duration::from_secs(30)).await,
        "replication never came up"
    );
    let rigs: Vec<Rig> = nodes
        .iter()
        .map(|n| {
            Rig::from_parts(
                n.svc.clone(),
                n.db.clone(),
                three::TEST_INSTANCE_ID,
                three::ORG,
            )
        })
        .collect();

    let run = run_id();
    let k_in = format!("tf-chaos-lead-{run}");
    create_topic(&b, None, false, &k_in, None, &[]).await;
    let rate = rate_of("TENTAFLOW_BRIDGE_CHAOS_RATE", 1_000);
    let seconds = 70u64;
    let per_partition = rate * seconds / u64::from(PARTS);
    let bridge = rigs[0].create_bridge(
        BridgeDef::kafka(&format!("lead-{run}"), &b, &b.plain, "none")
            .route(RouteDef::kafka_in(three::TOPIC, &[&k_in]).external("start", json!("earliest"))),
    );
    // The cursor topic of the bridge lives on A alone: this harness has no
    // placement of its own (in a cluster the placement of a new topic is the
    // coordinator's), and a node without an assignment of the topic cannot
    // read it ("not leader"), so the route would never start. A leads it and
    // holds its only replica, and keeps doing so while the lead of the target
    // topic moves round the nodes. Writes of the route's own node are all
    // there is to cover here: the pump of another node is M5-F.
    let cursor_topic = tentaflow_core::bus::topics::bridge_cursor_topic_name(&bridge.id);
    nodes[0]
        .svc
        .ensure_bridge_cursor(three::ORG, &bridge.id)
        .expect("the cursor topic of the bridge");
    let generation = tentaflow_core::db::repository::bus_topic_get(
        &nodes[0].db,
        three::TEST_INSTANCE_ID,
        three::ORG,
        &cursor_topic,
    )
    .expect("read the cursor topic row")
    .expect("the cursor topic row")
    .generation;
    let mut placed = three::assignment(generation, &["A"], "A", 1, 0);
    placed.topic = cursor_topic;
    nodes[0].manager.apply_assignment(placed).await;
    rigs[0].set_enabled(&bridge, true);
    let sup = rigs[0].supervisor();
    assert!(
        wait_running(&sup, &bridge, 0, WAIT).await.is_some(),
        "the in route did not start on A: {:?}; the cursor topic as A reads it: {:?}",
        snapshot_of(&sup, &bridge),
        nodes[0].svc.read_bridge_cursor(
            three::ORG,
            &bridge.id,
            tentaflow_core::bus::BridgeLogFrom::Last(1)
        )
    );
    let feeder = tokio::spawn(feed_kafka(
        vec![b.plain.hostport()],
        k_in.clone(),
        per_partition,
        rate,
        Arc::new(AtomicBool::new(false)),
        // The target topic of this harness drops a record whose key it has
        // seen (`three::build_cluster`).
        true,
    ));

    // A leads, then B, A again, C, A again, ...: the route is stopped and
    // started again by the handovers, mid batch whenever the timing says so.
    let transfers = rate_of("TENTAFLOW_BRIDGE_CHAOS_TRANSFERS", 8) as usize;
    let mut current = 0usize;
    let mut regained = 0usize;
    for step in 1..=transfers {
        tokio::time::sleep(Duration::from_millis(2_500)).await;
        let to = if current == 0 { 1 + (step / 2) % 2 } else { 0 };
        let started = Instant::now();
        let epoch = transfer_to(&nodes, current, to).await;
        assert!(
            wait_until(Duration::from_secs(10), || nodes[to].manager.role(
                three::ORG,
                three::TOPIC,
                0
            )
                == tentaflow_core::bus::PartitionRole::Leader { epoch })
            .await,
            "{} never led",
            nodes[to].id
        );
        eprintln!(
            "[leadership {step}] {} -> {} epoch {epoch} in {:.2}s; in route written so far: {}",
            nodes[current].id,
            nodes[to].id,
            started.elapsed().as_secs_f64(),
            rigs[to].count(three::TOPIC)
        );
        if to == 0 {
            regained += 1;
        }
        current = to;
    }
    // A leads at the end, so that its route can finish the work.
    if current != 0 {
        let epoch = transfer_to(&nodes, current, 0).await;
        assert!(
            wait_until(Duration::from_secs(10), || nodes[0].manager.role(
                three::ORG,
                three::TOPIC,
                0
            )
                == tentaflow_core::bus::PartitionRole::Leader { epoch })
            .await,
            "A never led again"
        );
    }
    let resent = feeder
        .await
        .expect("feeder task")
        .expect("the feeder wrote every message");
    let total = per_partition * u64::from(PARTS);
    let done = wait_until(Duration::from_secs(120), || {
        rigs[0].count(three::TOPIC) >= total
    })
    .await;
    tokio::time::sleep(Duration::from_secs(3)).await;
    let ids = rigs[0].ids_of(three::TOPIC);
    let q = quality(&ids, PARTS, per_partition);
    eprintln!(
        "[leadership] {transfers} transfers (A regained the lead {regained} times): topic total={} unique={} dup={} lost={} order_violations={}; deduplicated {}; feeder sent {resent} again",
        q.total,
        q.unique,
        q.duplicates,
        q.lost.len(),
        q.order_violations,
        snapshot_of(&sup, &bridge)
            .and_then(|s| s.routes.first().map(|r| r.deduplicated))
            .unwrap_or(0)
    );
    assert!(
        done && q.lost.is_empty(),
        "lost {:?} (count {} of {total}): {:?}",
        &q.lost[..q.lost.len().min(10)],
        rigs[0].count(three::TOPIC),
        snapshot_of(&sup, &bridge)
    );
    assert_eq!(q.order_violations, 0, "{:?}", q.order_examples);
    assert!(
        q.duplicates <= resent as usize,
        "{} duplicates after the handovers, the feeder sent {resent} again",
        q.duplicates
    );
    sup.close(Duration::from_secs(3)).await;
    three::shutdown_all(&nodes);
    let _ = cli(
        &b,
        None,
        "kafka-topics",
        vec!["--delete".into(), "--topic".into(), k_in],
    )
    .await;
}
