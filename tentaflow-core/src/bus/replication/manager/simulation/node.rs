// One node of a simulation: the real manager, leader, follower and log engine
// on a directory of its own, with the loops `replication::init` runs around
// them. Only the network, the ledger and the disk's stopping are made up.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Weak};
use std::time::Duration;

use tentaflow_bus::disk::SimulatedDisk;
use tentaflow_bus::{Durability, Partition, RollPolicy};
use tentaflow_protocol::environment::NodeEnvironment;

use super::ledger::LedgerView;
use super::network::Process;
use super::{roll, World, INSTANCE};
use crate::bus::replication::election;
use crate::bus::replication::follower::{FollowerConfig, FollowerStores};
use crate::bus::replication::frames::ReplProducerMark;
use crate::bus::replication::glue::{GlueFollowerFactory, GlueLeaderFactory, PartitionProvider};
use crate::bus::replication::init;
use crate::bus::replication::leader::LeaderConfig;
use crate::bus::replication::manager::{
    AssignmentStore, BusRecv, BusSend, LedgerAdmission, ReplAudit, ReplicationManager,
    ReplicationManagerConfig, Transport,
};
use crate::bus::replication::metrics::LeaderMetrics;
use crate::bus::replication::seam::Instant;
use crate::bus::topics::{Acks, WriteRule};
use crate::bus::ReplError;
use crate::mesh::iroh_manager::IrohMeshEvent;

/// How often the lease loop looks (`bus::native`'s setting).
const LEASE_CHECK_INTERVAL: Duration = Duration::from_millis(500);

pub(super) struct Node {
    pub process: Process,
    pub manager: Arc<ReplicationManager>,
    pub partition: Partition,
    pub disk: Arc<SimulatedDisk>,
    /// The factories hold it weakly, as they hold the `BusService`.
    _provider: Arc<Provider>,
}

struct Provider {
    dir: PathBuf,
    partition: Partition,
    stores: FollowerStores,
    rule: WriteRule,
}

impl PartitionProvider for Provider {
    fn instance_id(&self) -> &str {
        INSTANCE
    }

    fn partition(
        &self,
        _org: &str,
        _topic: &str,
        _partition: u32,
        _topic_generation: u64,
    ) -> Result<Partition, ReplError> {
        Ok(self.partition.clone())
    }

    fn partition_dir(&self, _org: &str, _topic: &str, _partition: u32) -> Option<PathBuf> {
        Some(self.dir.clone())
    }

    fn follower_stores(&self) -> FollowerStores {
        self.stores.clone()
    }

    fn producer_mark_for(
        &self,
        _org: &str,
        _topic: &str,
        _partition: u32,
        _base_offset: u64,
    ) -> Option<ReplProducerMark> {
        None
    }

    fn topic_acks(&self, _org: &str, _topic: &str) -> Option<Acks> {
        Some(self.rule.acks)
    }

    fn topic_write_rule(&self, _org: &str, _topic: &str) -> Option<WriteRule> {
        Some(self.rule)
    }
}

struct SimulatedTransport {
    world: Weak<World>,
    process: Process,
}

#[async_trait::async_trait]
impl Transport for SimulatedTransport {
    async fn open_stream(&self, node_id: &str) -> Result<(BusRecv, BusSend), ReplError> {
        let no_answer = || ReplError::Internal(format!("no answer from {node_id}"));
        let world = self.world.upgrade().ok_or_else(no_answer)?;
        let to = world.node_named(node_id).ok_or_else(no_answer)?;
        let (near, there, (recv, send)) = world
            .net
            .dial(self.process, to)
            .await
            .ok_or_else(no_answer)?;
        let peer = world.node(to).filter(|node| node.process == there);
        let peer = peer.ok_or_else(no_answer)?;
        let from = world.names[self.process.node].clone();
        let manager = Arc::clone(&peer.manager);
        tokio::spawn(async move {
            // As the router does when the mesh accepts a bus connection.
            manager.on_mesh_event(&IrohMeshEvent::BusConnectionAccepted {
                node_id: from.clone(),
            });
            manager.accept_stream(from, recv, send).await;
        });
        Ok(near)
    }
}

struct Audit {
    world: Weak<World>,
}

impl ReplAudit for Audit {
    fn failover(
        &self,
        _org: &str,
        _topic: &str,
        _partition: u32,
        _from_node: Option<&str>,
        to_node: &str,
        from_epoch: u32,
        to_epoch: u32,
        _duration_ms: u64,
        _reason: &str,
    ) {
        if let Some(world) = self.world.upgrade() {
            world.note(format!("{to_node} is elected: {from_epoch} -> {to_epoch}"));
        }
    }

    fn transfer(
        &self,
        _org: &str,
        _topic: &str,
        _partition: u32,
        _from_node: &str,
        _to_node: &str,
        _epoch: u32,
    ) {
    }

    fn copy_removed(
        &self,
        _org: &str,
        _topic: &str,
        _partition: u32,
        _node_id: &str,
        _epoch: u32,
        _copies: usize,
    ) {
    }
}

/// Everything in `from` but the lock the dead process may still hold.
fn copy_disk(from: &Path, to: &Path) -> std::io::Result<()> {
    for entry in std::fs::read_dir(from)? {
        let entry = entry?;
        let name = entry.file_name();
        if name != ".lock" {
            std::fs::copy(entry.path(), to.join(name))?;
        }
    }
    Ok(())
}

/// Starts the process `process` on what its node's last one left on disk.
pub(super) async fn start(
    world: &Arc<World>,
    process: Process,
    last_dir: Option<PathBuf>,
) -> (Arc<Node>, PathBuf) {
    let name = world.names[process.node].clone();
    let dir = world.root.join(format!("{name}-{}", process.life));
    std::fs::create_dir_all(&dir).expect("a directory for the node");
    if let Some(last) = last_dir {
        copy_disk(&last, &dir).expect("copying the node's disk");
        let _ = std::fs::remove_dir_all(&last);
    }
    let disk = SimulatedDisk::install(&dir);
    world.disks.lock().push(Arc::clone(&disk));
    let roll_policy = RollPolicy {
        max_bytes: 1 << 20,
        max_age: Duration::from_secs(1 << 30),
        max_batches: world.batches_per_segment,
        preallocate: false,
    };
    // A simulated disk keeps all it was given: the flush is there to fail.
    let partition = Partition::open(&dir, roll_policy, Durability::FsyncBatch, 16)
        .expect("opening the partition");
    let provider = Arc::new(Provider {
        dir: dir.clone(),
        partition: partition.clone(),
        stores: world.stores.clone(),
        rule: world.rule,
    });
    let transport: Arc<dyn Transport> = Arc::new(SimulatedTransport {
        world: Arc::downgrade(world),
        process,
    });
    let ledger = Arc::new(LedgerView {
        world: Arc::downgrade(world),
        process,
    });
    let as_provider = Arc::clone(&provider) as Arc<dyn PartitionProvider>;
    let manager = ReplicationManager::new(ReplicationManagerConfig {
        instance_id: INSTANCE.to_string(),
        local_node_id: name.clone(),
        local_env: NodeEnvironment::Prod,
        transport: Arc::clone(&transport),
        ledger: Arc::clone(&ledger) as Arc<dyn LedgerAdmission>,
        assignments: Arc::clone(&ledger) as Arc<dyn AssignmentStore>,
        leader_factory: Arc::new(GlueLeaderFactory::new(
            name.clone(),
            NodeEnvironment::Prod,
            Arc::clone(&as_provider),
            transport,
            LeaderConfig::default(),
            Arc::new(LeaderMetrics::new()),
        )),
        follower_factory: Arc::new(GlueFollowerFactory::new(
            name.clone(),
            NodeEnvironment::Prod,
            as_provider,
            FollowerConfig::default(),
        )),
        audit: Arc::new(Audit {
            world: Arc::downgrade(world),
        }),
        leo_query_timeout: election::LEO_QUERY_TIMEOUT,
        majority_await_timeout: election::MAJORITY_AWAIT_TIMEOUT,
    });
    let node = Arc::new(Node {
        process,
        manager: Arc::clone(&manager),
        partition,
        disk: Arc::clone(&disk),
        _provider: provider,
    });
    world.net.started(process, disk);
    world.place(process.node, Arc::clone(&node));

    // From here on as `replication::init`.
    let rows = ledger
        .list_for_node(INSTANCE, &name)
        .expect("the ledger's copy");
    for row in rows {
        manager.apply_assignment(row).await;
    }
    init::spawn_lease_check_loop(Arc::clone(&manager), LEASE_CHECK_INTERVAL);
    let reachable: Vec<String> = (0..world.names.len())
        .filter(|peer| *peer != process.node && world.net.connected(process.node, *peer))
        .map(|peer| world.names[peer].clone())
        .collect();
    manager.seed_connected_peers(&reachable);
    init::spawn_assignment_poll_loop(
        Arc::clone(&manager),
        ledger,
        INSTANCE.to_string(),
        name,
        world.ledger.applied(process.node),
    );
    tokio::spawn(watch_peers(Arc::clone(world), Arc::clone(&node)));
    tokio::spawn(flush_meta(Arc::clone(&node)));
    (node, dir)
}

/// The mesh as this node sees it: a heartbeat of every peer it hears, and a
/// connection that comes and goes some time after the link did.
async fn watch_peers(world: Arc<World>, node: Arc<Node>) {
    let me = node.process.node;
    let shutdown = node.manager.shutdown_token();
    let peers: Vec<usize> = (0..world.names.len()).filter(|peer| *peer != me).collect();
    let mut up: Vec<Option<Process>> = peers
        .iter()
        .map(|peer| {
            world
                .net
                .process(*peer)
                .filter(|_| world.net.connected(me, *peer))
        })
        .collect();
    let mut changes_at: Vec<Option<Instant>> = vec![None; peers.len()];
    loop {
        tokio::time::sleep(Duration::from_millis(400 + roll(200))).await;
        if shutdown.is_cancelled() || !world.net.runs(node.process) {
            return;
        }
        for (at, peer) in peers.iter().enumerate() {
            let node_id = world.names[*peer].clone();
            let there = world
                .net
                .process(*peer)
                .filter(|_| world.net.connected(me, *peer));
            if up[at].is_some() && world.net.reaches(*peer, me) {
                node.manager
                    .on_mesh_event(&IrohMeshEvent::HeartbeatReceived {
                        node_id: node_id.clone(),
                        heartbeat: Vec::new(),
                    });
            }
            if there == up[at] {
                changes_at[at] = None;
                continue;
            }
            let notices = match changes_at[at] {
                Some(notices) => notices,
                None => {
                    let after = if up[at].is_some() {
                        2_000 + roll(13_000)
                    } else {
                        roll(2_000)
                    };
                    *changes_at[at].insert(Instant::now() + Duration::from_millis(after))
                }
            };
            if Instant::now() < notices {
                continue;
            }
            changes_at[at] = None;
            if up[at].take().is_some() {
                node.manager
                    .on_mesh_event(&IrohMeshEvent::PeerDisconnected { node_id });
            } else {
                up[at] = there;
                node.manager
                    .on_mesh_event(&IrohMeshEvent::PeerConnected { node_id });
            }
        }
    }
}

/// The engine persists a moved high watermark about every 500 ms of its own
/// clock; here it is told to, on the simulation's.
async fn flush_meta(node: Arc<Node>) {
    let shutdown = node.manager.shutdown_token();
    let mut persisted = node.partition.high_watermark();
    while !shutdown.is_cancelled() {
        tokio::time::sleep(Duration::from_millis(500 + roll(1_000))).await;
        let now = node.partition.high_watermark();
        if now != persisted && node.partition.flush_meta().is_ok() {
            persisted = now;
        }
    }
}
