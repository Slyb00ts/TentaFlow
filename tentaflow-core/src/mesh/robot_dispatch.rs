// =============================================================================
// File: mesh/robot_dispatch.rs
// Purpose: SENDER + DISCOVERY side of cross-node robot control. Exactly ONE node
//          owns a robot addon + physical access; every other node controls it by
//          sending a `MeshCommandType::RobotControl` to the owner. This module:
//            - advertises which robots THIS node owns (a compact in-memory robot
//              registry, fed from the local enabled `[robot] controls_robot=true`
//              addons), and ingests peers' advertisements over the mesh;
//            - resolves the owner of a `robot_id` (Local / Remote(node) / Unknown)
//              via a PURE, unit-testable selection over advertised entries;
//            - builds a fresh `RobotControlRequest` (uuid, expiry window, sender-
//              side velocity clamp) and routes it: Local → the SAME shared local-
//              execute path the receiver uses; Remote → CBOR over the mesh.
//          The mesh send is behind a small `RobotCommandSender` trait so the
//          routing decision (local/remote/unknown + request building) is testable
//          with a fake sender - no mesh, no robot, no second node required.
// =============================================================================

use std::collections::HashMap;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use parking_lot::RwLock;
use serde::{Deserialize, Serialize};
use tracing::warn;

use crate::db::DbPool;
use crate::mesh::robot_control::{
    plan_execution, RejectReason, RobotAction, RobotControlRequest, RobotControlResponse,
    MAX_MOVE_DURATION_MS, MAX_VELOCITY,
};

/// Default validity window for a NON-move action: a few seconds is ample for the
/// command to reach the owner and execute, while still bounding replay.
pub const DEFAULT_COMMAND_WINDOW_MS: u64 = 4_000;

/// Hard deadline for a single robot `<package>.status` tool call during an
/// advertisement refresh. The status read runs the addon's wasmtime instance,
/// which may be busy or blocked on its own network call to an unreachable robot;
/// a slow/hung instance must NOT stall the refresh (and, by extension, the mesh).
/// On timeout the robot is treated exactly like the offline path: not advertised.
const STATUS_CALL_TIMEOUT: Duration = Duration::from_secs(2);

/// A robot advertised on the mesh: which logical robot exists and which node owns
/// it (has the physical link + the enabled `[robot]` addon). Compact on purpose -
/// it carries only what a controller needs to resolve the owner, never any
/// safety/secret detail (the owner re-clamps and re-authorizes locally).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AdvertisedRobot {
    /// The owning addon instance id - the value a controller passes as `robot_id`.
    pub robot_id: String,
    /// Package/base id of the owning addon (e.g. "go2"); informational + lets a
    /// controller address by base id when exactly one instance exists.
    pub package_id: String,
    /// Robot kind from the manifest ("quadruped", "drone", ...); informational.
    pub kind: Option<String>,
    /// Endpoint-id hex of the node that owns this robot.
    pub node_id: String,
    /// Owning organization (tenant) of the robot addon instance. A controller
    /// node must only fetch a remote robot's camera when ITS OWN org matches this
    /// - `camera.read` + trusted-registry membership alone do not scope tenants.
    /// Appended last for wire compat: an old peer's announce decodes with
    /// `org_id` defaulting to empty (`#[serde(default)]`, ciborium APPEND-AT-END
    /// rule), which the requester-side scope check treats as a non-match.
    #[serde(default)]
    pub org_id: String,
    /// The owning node's NODE-LOCAL camera id for this robot's video feed, if it
    /// has one yet. Camera rows are never synced (they are node-local by design),
    /// so a controller node otherwise has no way to know which camera id maps to
    /// a remote robot - carrying it here lets the dashboard tile request the
    /// remote camera through the existing frame_proxy mechanism. `None` when the
    /// robot has not been granted a camera yet.
    pub camera_id: Option<String>,
    /// Connection/telemetry status string from the owning addon's `<pkg>.status`
    /// tool (e.g. "online"). Informational for any node browsing the mesh robot
    /// catalog - ownership still gates on the online check, not this raw value.
    /// Appended for wire compat: an old peer's announce decodes with an empty
    /// status (`#[serde(default)]`, ciborium APPEND-AT-END rule).
    #[serde(default)]
    pub status: String,
    /// Battery percentage (0..100) if the robot reports it, else `None`.
    #[serde(default)]
    pub battery_percent: Option<f32>,
    /// Last measured round-trip latency to the physical robot in ms, if known.
    #[serde(default)]
    pub rtt_ms: Option<u32>,
    /// Capability ids the robot exposes (e.g. "move", "sit"), advertised so a
    /// controller node can present available actions without owning the addon.
    #[serde(default)]
    pub capabilities: Vec<String>,
    /// Rich capability descriptors (label / risk / param schema) driving a
    /// capability-based control UI. Appended last for wire compat: an old peer's
    /// announce decodes with an empty vec (`#[serde(default)]`, ciborium
    /// APPEND-AT-END rule), and a robot addon that emits no `actions_meta` simply
    /// advertises none - the UI then falls back to the flat capability chips.
    #[serde(default)]
    pub actions_meta: Vec<AdvertisedAction>,
    /// Structured runtime telemetry SNAPSHOT (gait / velocity / IMU / battery
    /// detail) read at the advertisement cadence - NOT a high-rate stream. It is
    /// EXCLUDED from `robots_structurally_equal` so its per-tick jitter (imu, etc.)
    /// never drives an `Updated`-delta broadcast storm; the latest snapshot still
    /// rides along on any structural `Updated` and on the periodic full ANNOUNCE.
    /// Appended last for wire compat: an old peer's announce decodes with `None`
    /// (`#[serde(default)]`, ciborium APPEND-AT-END rule).
    #[serde(default)]
    pub telemetry: Option<RobotTelemetrySnapshot>,
    /// SMALL LiDAR availability snapshot (enabled / available / point count /
    /// resolution / origin / frame_seq / ts) - NOT the point cloud. Like
    /// `telemetry` it is EXCLUDED from `robots_structurally_equal` so its per-frame
    /// `frame_seq`/`point_count` churn never drives an `Updated`-delta storm; the
    /// latest snapshot still rides any structural `Updated` and the periodic full
    /// ANNOUNCE. Appended last for wire compat (`#[serde(default)]`, ciborium
    /// APPEND-AT-END rule): an old peer decodes it as `None`.
    #[serde(default)]
    pub lidar: Option<RobotLidarSnapshot>,
    /// Operator setting: the robot reacts to people's gestures seen by its camera.
    /// A setting, not live data, so unlike `lidar` it IS part of
    /// `robots_structurally_equal` - peers learn of a toggle with the next delta.
    /// Appended last (`#[serde(default)]`): an old peer decodes it as off.
    #[serde(default)]
    pub gestures_enabled: bool,
}

/// SMALL LiDAR availability snapshot mirrored from the owning addon's
/// `status.lidar`. NEVER carries the point cloud - only enough for the UI and for
/// a future renderer to know a fresh frame exists (then pull it on demand).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct RobotLidarSnapshot {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub available: bool,
    #[serde(default)]
    pub point_count: u32,
    #[serde(default)]
    pub resolution: Option<f32>,
    #[serde(default)]
    pub origin: Vec<f64>,
    #[serde(default)]
    pub frame_seq: u64,
    #[serde(default)]
    pub last_update_ts: i64,
}

/// IMU snapshot a robot reports (orientation + temperature). Every field is
/// optional so absence is representable (capability-absent, never fabricated).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct RobotImuSnapshot {
    #[serde(default)]
    pub roll: Option<f64>,
    #[serde(default)]
    pub pitch: Option<f64>,
    #[serde(default)]
    pub yaw: Option<f64>,
    #[serde(default)]
    pub quaternion: Vec<f64>,
    #[serde(default)]
    pub temperature: Option<f64>,
}

/// Battery detail beyond the flat percentage: voltage / current / cell SOC /
/// pack temperature. All optional.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct RobotBatterySnapshot {
    #[serde(default)]
    pub soc: Option<f64>,
    #[serde(default)]
    pub voltage: Option<f64>,
    #[serde(default)]
    pub current: Option<f64>,
    #[serde(default)]
    pub temperature: Option<f64>,
}

/// Structured runtime telemetry snapshot, mirrored from the owning addon's
/// `status.telemetry`. Every field optional / a possibly-empty vector so a robot
/// that omits a value simply leaves it out.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct RobotTelemetrySnapshot {
    #[serde(default)]
    pub mode: Option<i64>,
    #[serde(default)]
    pub gait_type: Option<i64>,
    #[serde(default)]
    pub body_height: Option<f64>,
    #[serde(default)]
    pub vx: Option<f64>,
    #[serde(default)]
    pub vy: Option<f64>,
    #[serde(default)]
    pub vyaw: Option<f64>,
    #[serde(default)]
    pub position: Vec<f64>,
    #[serde(default)]
    pub foot_force: Vec<f64>,
    #[serde(default)]
    pub imu: Option<RobotImuSnapshot>,
    #[serde(default)]
    pub battery: Option<RobotBatterySnapshot>,
    /// Leg joint angles (rad), Go2 order FR/FL/RR/RL × hip/thigh/calf (empty absent).
    /// APPENDED LAST for wire back-compat (new fields go at the end).
    #[serde(default)]
    pub joints: Vec<f64>,
    /// World pose (odom frame) from the robot's lidar odometry: position [x,y,z] m.
    /// APPENDED for wire back-compat - keep new fields after this.
    #[serde(default)]
    pub pose_position: Vec<f64>,
    /// World orientation quaternion [x,y,z,w] paired with `pose_position`.
    #[serde(default)]
    pub pose_orientation: Vec<f64>,
}

/// One numeric parameter of a parametered robot action, with the inclusive range
/// the UI bounds its input to (the owner re-clamps on receipt regardless).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AdvertisedActionParam {
    pub name: String,
    pub min: f64,
    pub max: f64,
}

/// Rich descriptor of ONE advertised robot control, mirrored from the owning
/// addon's `<pkg>.status` `actions_meta`. Carries the human label, risk tier and
/// param schema so a controller node can render a capability-driven UI and gate
/// high-risk acrobatics without hardcoding any per-robot action list.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AdvertisedAction {
    pub kind: String,
    pub label: String,
    pub risk: String,
    #[serde(default)]
    pub acrobatic: bool,
    #[serde(default)]
    pub read_only: bool,
    #[serde(default)]
    pub params: Vec<AdvertisedActionParam>,
}

/// CBOR wire payload for the robot advertisement broadcast: one node's complete
/// set of owned robots. Mirrors the services-announce shape (full snapshot, not a
/// delta) so the receiving registry can `replace_node` idempotently.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RobotsAnnouncePayload {
    pub from_node_id: String,
    pub robots: Vec<AdvertisedRobot>,
}

/// Pull request: a newly-connected peer asks for our complete owned-robot set.
/// Mirrors `MeshServicesGetPayload` - the responder replies with a full snapshot
/// (`RobotsGetResponsePayload`), which the requester `replace_node`s.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RobotsGetPayload {
    pub from_node_id: String,
}

/// Response to a `RobotsGetPayload` - the full set of robots THIS node owns.
/// Mirrors `MeshServicesGetResponsePayload` (full snapshot, idempotent
/// `replace_node`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RobotsGetResponsePayload {
    pub from_node_id: String,
    pub robots: Vec<AdvertisedRobot>,
}

/// Push delta - emitted immediately after the local owned-robot set changes.
/// Mirrors `MeshServicesUpdatePayload`: the receiver applies `change` to that
/// node's view via `MeshRobotRegistry::apply_change`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RobotsUpdatePayload {
    pub from_node_id: String,
    pub change: RobotChange,
}

/// An incremental change to one node's advertised robots. Mirrors
/// `tentaflow_protocol::message_body::ServiceChange` (Added/Updated/Removed),
/// keyed by the robot's instance id string for the Removed case.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum RobotChange {
    Added(AdvertisedRobot),
    Updated(AdvertisedRobot),
    Removed(String),
}

/// In-memory aggregator of robots advertised by every reachable mesh node plus
/// the local node. Mirrors `MeshServicesRegistry` deliberately - its own
/// isolated store, so robot advertisement never pollutes the inference-services
/// catalog / routing. Readers (the resolver) operate purely on a merged snapshot.
#[derive(Default)]
pub struct MeshRobotRegistry {
    /// `node_id` → that node's advertised robots. The local node's own entry is
    /// kept here too (under the local node id) via `replace_local`. ONLINE robots
    /// only - this is what the owner-resolver and peer pull-on-connect read.
    by_node: RwLock<HashMap<String, Vec<AdvertisedRobot>>>,
    /// This node's configured-but-OFFLINE robots. Deliberately separate from
    /// `by_node`: it must NOT feed owner-resolution, control routing, or peer
    /// gossip - only the local robots-list handler merges it in so the owner can
    /// see and open a powered-down robot it owns.
    local_offline: RwLock<Vec<AdvertisedRobot>>,
}

impl MeshRobotRegistry {
    pub fn new() -> Self {
        Self {
            by_node: RwLock::new(HashMap::new()),
            local_offline: RwLock::new(Vec::new()),
        }
    }

    /// Replace this node's owned-robot list (called by the advertiser after
    /// enumerating local robot addons).
    pub fn replace_local(&self, local_node_id: &str, robots: Vec<AdvertisedRobot>) {
        self.replace_node(local_node_id, robots);
    }

    /// Replace one node's advertised robots (local OR a peer announce). An empty
    /// vector drops the node's entry so a peer that stopped owning robots stops
    /// resolving.
    pub fn replace_node(&self, node_id: &str, robots: Vec<AdvertisedRobot>) {
        let mut g = self.by_node.write();
        if robots.is_empty() {
            g.remove(node_id);
        } else {
            g.insert(node_id.to_string(), robots);
        }
    }

    /// Apply an incremental change to `node_id`'s advertised robots. Mirrors
    /// `MeshServicesRegistry::apply_change`: `Added`/`Updated` upsert by
    /// `robot_id` (creating the node entry if absent - a delta may arrive before
    /// any full snapshot), `Removed` filters by `robot_id` and drops the node
    /// entry entirely once it holds no robots (so a node that lost its last robot
    /// stops resolving).
    pub fn apply_change(&self, node_id: &str, change: RobotChange) {
        let mut g = self.by_node.write();
        match change {
            RobotChange::Added(robot) | RobotChange::Updated(robot) => {
                let entry = g.entry(node_id.to_string()).or_default();
                if let Some(slot) = entry.iter_mut().find(|r| r.robot_id == robot.robot_id) {
                    *slot = robot;
                } else {
                    entry.push(robot);
                }
            }
            RobotChange::Removed(robot_id) => {
                if let Some(entry) = g.get_mut(node_id) {
                    entry.retain(|r| r.robot_id != robot_id);
                    if entry.is_empty() {
                        g.remove(node_id);
                    }
                }
            }
        }
    }

    /// Drop a node's advertisements (peer disconnected / trust revoked).
    pub fn remove_node(&self, node_id: &str) {
        self.by_node.write().remove(node_id);
    }

    /// Flat snapshot of every advertised robot across all known nodes.
    pub fn all(&self) -> Vec<AdvertisedRobot> {
        self.by_node.read().values().flatten().cloned().collect()
    }

    /// Apply an accepted LiDAR toggle to the cached entries of `robot_id` at once.
    /// The advertiser refreshes them only every ~10 s, and until then every robots
    /// list would hand the dashboard the old value and flip its toggle back. The
    /// next refresh replaces the entry with what the robot reports.
    pub fn set_lidar_enabled(&self, robot_id: &str, enabled: bool) {
        let apply = |r: &mut AdvertisedRobot| {
            if r.robot_id != robot_id {
                return;
            }
            if let Some(l) = r.lidar.as_mut() {
                l.enabled = enabled;
                if !enabled {
                    l.available = false;
                }
            }
        };
        self.by_node.write().values_mut().flatten().for_each(apply);
        self.local_offline.write().iter_mut().for_each(apply);
    }

    /// Apply an accepted gesture-reaction toggle to the cached entries of
    /// `robot_id` at once, for the same reason as `set_lidar_enabled`; the gesture
    /// engine also follows this cache, so reactions start/stop with the toggle.
    pub fn set_gestures_enabled(&self, robot_id: &str, enabled: bool) {
        let apply = |r: &mut AdvertisedRobot| {
            if r.robot_id == robot_id {
                r.gestures_enabled = enabled;
            }
        };
        self.by_node.write().values_mut().flatten().for_each(apply);
        self.local_offline.write().iter_mut().for_each(apply);
    }

    /// Snapshot of the robots THIS node owns, read straight from the cached local
    /// entry the advertiser refreshes every ~10 s. Serves the `RobotsGet` reply
    /// without re-running any addon status tool, so a trusted peer's GET is a cheap
    /// in-memory read and cannot drive per-request status probes.
    pub fn local_robots(&self, local_node_id: &str) -> Vec<AdvertisedRobot> {
        self.by_node
            .read()
            .get(local_node_id)
            .cloned()
            .unwrap_or_default()
    }

    /// `(robot_id, camera_id)` of every robot THIS node owns that has gesture
    /// reactions on and a camera - the work-list of the gesture engine. Only
    /// online robots are in the local entry, so an offline robot never reacts.
    pub fn local_gesture_robots(&self, local_node_id: &str) -> Vec<(String, String)> {
        self.local_robots(local_node_id)
            .into_iter()
            .filter(|r| r.gestures_enabled)
            .filter_map(|r| {
                let cam = r.camera_id.filter(|c| !c.is_empty())?;
                Some((r.robot_id, cam))
            })
            .collect()
    }

    /// Replace this node's configured-but-offline robots (owner-local view only).
    pub fn set_local_offline(&self, robots: Vec<AdvertisedRobot>) {
        *self.local_offline.write() = robots;
    }

    /// This node's configured-but-offline robots - merged ONLY into the local
    /// robots-list handler so the owner can see/open a powered-down robot. Never
    /// used by the resolver, control routing, or peer gossip.
    pub fn local_offline(&self) -> Vec<AdvertisedRobot> {
        self.local_offline.read().clone()
    }
}

/// Process-global robot registry. Self-contained (like `node_info_collector`'s
/// module state) so robot discovery needs no `AppState`/`ServiceManager`
/// plumbing change in this sub-chunk; the announce handler and the advertiser
/// both reach it through `global()`.
pub fn global() -> &'static MeshRobotRegistry {
    static REG: OnceLock<MeshRobotRegistry> = OnceLock::new();
    REG.get_or_init(MeshRobotRegistry::new)
}

/// Build this node's advertisement from its enabled robot addons and publish it
/// into the global registry under `local_node_id`. Returns the list so the caller
/// can also CBOR-encode + broadcast it to trusted peers.
pub async fn refresh_local_advertisement(db: &DbPool, local_node_id: &str) -> Vec<AdvertisedRobot> {
    // Ownership means PHYSICALLY CONNECTED, not merely installed. A node that has
    // the robot addon installed but no live link (e.g. no physical access) must
    // NOT advertise the robot, otherwise it would wrongly resolve itself as owner
    // and never route control to the node that actually holds the connection.
    //
    // The connection state AND the camera id both live in the robot addon's
    // PRIVATE SQLite, which Core does not read directly. Both are resolved through
    // the addon's read-only `<package>.status` tool: its result carries `status`
    // ("online" == connected) and `camera_id`. A robot whose status is not online
    // is dropped from the advertisement entirely. This runs frequently (~every
    // 10 s), so a read-only tool call per owned robot is acceptable.
    let addon_manager = dispatch_context().map(|c| c.addon_manager);
    let candidates = crate::mesh::command_executor::collect_local_robot_addons(db);
    // ONLINE robots only ever enter the shared registry + peer broadcast - the
    // resolver and peer pull-on-connect must keep treating offline robots as
    // non-existent (a powered-down robot must NOT make this node win ownership).
    // Configured-but-offline robots go to a SEPARATE owner-local store
    // (`set_local_offline`) that only this node's dashboard list reads.
    let mut robots: Vec<AdvertisedRobot> = Vec::with_capacity(candidates.len());
    let mut offline: Vec<AdvertisedRobot> = Vec::new();
    for c in candidates {
        // Without a wired addon manager we cannot read the status tool, so we
        // cannot prove the robot is connected - do not advertise it.
        let Some(am) = addon_manager.as_ref() else {
            break;
        };
        // Tenant of this robot, resolved ONCE: the status is read in it and
        // the robot is announced in it, so a restart of the service between
        // the two cannot attribute one org's status to another.
        let org_id = robot_org_id(am, &c.addon_id);
        let telemetry = read_robot_status(am, &c.addon_id, &c.package_id, &org_id).await;
        if !telemetry.is_online {
            // Owner-local visibility: record the configured robot as offline so the
            // owner's OWN dashboard can see and open it while it is powered down
            // (status / detail review, auto-reconnect indicator). This goes to the
            // SEPARATE owner-local store, never the shared registry - so it is
            // never gossiped to peers AND never wins owner-resolution / control
            // routing (which only consider online registry entries).
            let status = if telemetry.status.is_empty() {
                "offline".to_string()
            } else {
                telemetry.status
            };
            offline.push(AdvertisedRobot {
                robot_id: c.addon_id,
                package_id: c.package_id,
                kind: c.kind,
                node_id: local_node_id.to_string(),
                org_id,
                camera_id: None,
                status,
                battery_percent: None,
                rtt_ms: None,
                capabilities: Vec::new(),
                actions_meta: Vec::new(),
                telemetry: None,
                lidar: None,
                gestures_enabled: false,
            });
            continue;
        }
        // A successful online status may still omit camera_id (no camera yet);
        // preserve the last-known one across a transient camera gap so the
        // remote tile does not flicker. A genuine empty camera_id from an
        // online robot is honored.
        let camera_id = telemetry
            .camera_id
            .clone()
            .or_else(|| last_advertised_camera_id(&c.addon_id, local_node_id));
        robots.push(AdvertisedRobot {
            robot_id: c.addon_id,
            package_id: c.package_id,
            kind: c.kind,
            node_id: local_node_id.to_string(),
            org_id,
            camera_id,
            status: telemetry.status,
            battery_percent: telemetry.battery_percent,
            rtt_ms: telemetry.rtt_ms,
            capabilities: telemetry.capabilities,
            actions_meta: telemetry.actions_meta,
            telemetry: telemetry.telemetry,
            lidar: telemetry.lidar,
            gestures_enabled: telemetry.gestures_enabled,
        });
    }
    // Shared registry + peer broadcast get ONLINE robots only (resolver and
    // pull-on-connect stay online-only). Offline robots go to the owner-local
    // store, read solely by this node's robots-list handler.
    global().replace_local(local_node_id, robots.clone());
    global().set_local_offline(offline);
    robots
}

/// The organization a local robot belongs to: the one its service was started
/// for. A service started at boot or on enable has none (and an unscoped
/// install carries an empty one): it runs in the default org, so the robot is
/// visible to the default-org session.
pub fn robot_org_id(addon_manager: &crate::addon::AddonManager, addon_id: &str) -> String {
    addon_manager
        .service_org_id(addon_id)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| crate::services::org::DEFAULT_ORG_ID.to_string())
}

/// PURE telemetry extracted from a robot addon's `<pkg>.status` tool result. A
/// failed/timed-out status read is represented by `RobotStatusTelemetry::offline()`
/// (the robot cannot be proven connected, so it must not be advertised as owned).
#[derive(Debug, Clone, PartialEq)]
pub struct RobotStatusTelemetry {
    pub is_online: bool,
    pub status: String,
    pub camera_id: Option<String>,
    pub battery_percent: Option<f32>,
    pub rtt_ms: Option<u32>,
    pub capabilities: Vec<String>,
    pub actions_meta: Vec<AdvertisedAction>,
    pub telemetry: Option<RobotTelemetrySnapshot>,
    pub lidar: Option<RobotLidarSnapshot>,
    pub gestures_enabled: bool,
}

impl RobotStatusTelemetry {
    /// The offline sentinel used whenever the status tool cannot be read.
    fn offline() -> Self {
        Self {
            is_online: false,
            status: String::new(),
            camera_id: None,
            battery_percent: None,
            rtt_ms: None,
            capabilities: Vec::new(),
            actions_meta: Vec::new(),
            telemetry: None,
            lidar: None,
            gestures_enabled: false,
        }
    }
}

/// Read a robot addon's read-only `<package>.status` tool and extract its
/// telemetry (online state, camera id, battery, rtt, capabilities). A tool
/// failure is treated as NOT online (the robot cannot be proven connected, so it
/// must not be advertised as owned) and is logged so a broken status tool is
/// diagnosable. The parse itself is the PURE `parse_status_telemetry` helper.
///
/// `call_tool_system` is a synchronous, BLOCKING wasmtime call: it can hang
/// if the addon instance is busy (e.g. its `on_tick` is stuck on a network call to
/// an unreachable robot). It therefore runs on the blocking pool under a hard
/// `STATUS_CALL_TIMEOUT`. Timeout OR error → treat the robot as NOT online, so a
/// slow/hung instance can never stall the refresh loop.
async fn read_robot_status(
    addon_manager: &Arc<crate::addon::AddonManager>,
    addon_id: &str,
    package_id: &str,
    org_id: &str,
) -> RobotStatusTelemetry {
    let tool = format!("{package_id}.status");
    let am = addon_manager.clone();
    let addon = addon_id.to_string();
    let tool_name = tool.clone();
    let org_id = org_id.to_owned();
    let join = tokio::time::timeout(
        STATUS_CALL_TIMEOUT,
        tokio::task::spawn_blocking(move || {
            // The status lives in the robot's store of the org it is
            // announced in, and is read there only.
            am.call_tool_system(&addon, &tool_name, serde_json::Value::Null, &org_id)
        }),
    )
    .await;
    match join {
        Ok(Ok(Ok(result))) => parse_status_telemetry(&result),
        Ok(Ok(Err(e))) => {
            warn!(
                addon = %addon_id,
                tool = %tool,
                "robot advertise: status tool failed; treating robot as offline: {e}"
            );
            RobotStatusTelemetry::offline()
        }
        Ok(Err(e)) => {
            warn!(
                addon = %addon_id,
                tool = %tool,
                "robot advertise: status task panicked; treating robot as offline: {e}"
            );
            RobotStatusTelemetry::offline()
        }
        Err(_) => {
            warn!(
                addon = %addon_id,
                tool = %tool,
                "robot advertise: status tool timed out; treating robot as offline"
            );
            RobotStatusTelemetry::offline()
        }
    }
}

/// PURE extraction of telemetry from a `status` tool result. The robot is online
/// iff its `status` field, trimmed and compared case-insensitively, equals
/// "online" (the same gate the go2 addon's `send_sport_gated` uses to decide
/// local-vs-remote). Any other or missing value fails to offline. `battery_pct`
/// is honored only when non-negative (the go2 addon stores -1 for "unknown");
/// `rtt_ms` likewise. `capabilities` is the optional string array.
fn parse_status_telemetry(status: &serde_json::Value) -> RobotStatusTelemetry {
    let raw_status = status
        .get("status")
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_string())
        .unwrap_or_default();
    let is_online = raw_status.eq_ignore_ascii_case("online");
    let battery_percent = status
        .get("battery_pct")
        .and_then(|v| v.as_f64())
        .filter(|n| *n >= 0.0)
        .map(|n| n as f32);
    let rtt_ms = status
        .get("rtt_ms")
        .and_then(|v| v.as_i64())
        .filter(|n| *n >= 0)
        .map(|n| n as u32);
    let capabilities = status
        .get("capabilities")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|c| c.as_str())
                .map(|s| s.to_string())
                .collect()
        })
        .unwrap_or_default();
    let actions_meta = parse_actions_meta(status);
    let telemetry = parse_telemetry_snapshot(status);
    let lidar = parse_lidar_snapshot(status);
    let gestures_enabled = status
        .get("gestures_enabled")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    RobotStatusTelemetry {
        is_online,
        status: raw_status,
        camera_id: parse_status_camera_id(status),
        battery_percent,
        rtt_ms,
        capabilities,
        actions_meta,
        telemetry,
        lidar,
        gestures_enabled,
    }
}

/// PURE extraction of the SMALL `lidar` availability sub-object from a `status`
/// result. Absence of the whole object → `None` (no LiDAR capability). Within it,
/// each field is read independently; a missing scalar uses the safe absent value
/// (false / 0 / `None` / empty) and is NEVER fabricated. The point cloud is never
/// carried here - only availability metadata.
fn parse_lidar_snapshot(status: &serde_json::Value) -> Option<RobotLidarSnapshot> {
    let l = status.get("lidar")?;
    if !l.is_object() {
        return None;
    }
    let enabled = l.get("enabled").and_then(|v| v.as_bool()).unwrap_or(false);
    let available = l
        .get("available")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let point_count = l
        .get("point_count")
        .and_then(|v| v.as_u64())
        .map(|n| n.min(u32::MAX as u64) as u32)
        .unwrap_or(0);
    let resolution = l
        .get("resolution")
        .and_then(|v| v.as_f64())
        .filter(|n| n.is_finite() && *n > 0.0)
        .map(|n| n as f32);
    let origin = parse_fixed_f64_array(l.get("origin"));
    let frame_seq = l.get("frame_seq").and_then(|v| v.as_u64()).unwrap_or(0);
    let last_update_ts = l
        .get("last_update_ts")
        .and_then(|v| v.as_i64())
        .unwrap_or(0);
    Some(RobotLidarSnapshot {
        enabled,
        available,
        point_count,
        resolution,
        origin,
        frame_seq,
        last_update_ts,
    })
}

/// PURE all-or-nothing read of a fixed-layout `[a, b, c, ...]` numeric sensor
/// array (position, foot_force, quaternion, …). These arrays carry positional
/// identity (e.g. `foot_force[0]` is a specific foot), so if ANY element is
/// missing/null/non-numeric the WHOLE vector is dropped rather than compacted -
/// a compacted partial would shift indices and corrupt the per-position mapping.
/// Empty when absent, not an array, or any element is non-numeric.
fn parse_fixed_f64_array(v: Option<&serde_json::Value>) -> Vec<f64> {
    let Some(arr) = v.and_then(|v| v.as_array()) else {
        return Vec::new();
    };
    let mut out = Vec::with_capacity(arr.len());
    for elem in arr {
        match elem.as_f64() {
            Some(n) => out.push(n),
            None => return Vec::new(),
        }
    }
    out
}

/// PURE extraction of the structured `telemetry` snapshot from a `status` result.
/// Absence of the whole object → `None` (capability-absent). Within it, every
/// field is read independently: a missing scalar stays `None`, a missing array
/// stays empty - never an invented value. The IMU and battery sub-objects are
/// likewise omitted entirely when neither carries any value.
fn parse_telemetry_snapshot(status: &serde_json::Value) -> Option<RobotTelemetrySnapshot> {
    let t = status.get("telemetry")?;
    if !t.is_object() {
        return None;
    }
    let num = |k: &str| t.get(k).and_then(|v| v.as_f64());
    let int = |k: &str| t.get(k).and_then(|v| v.as_i64());
    let arr = |k: &str| -> Vec<f64> { parse_fixed_f64_array(t.get(k)) };

    let velocity = t.get("velocity");
    let vnum = |k: &str| velocity.and_then(|v| v.get(k)).and_then(|v| v.as_f64());

    let imu = parse_imu_snapshot(t.get("imu"));
    let battery = parse_battery_snapshot(t.get("battery"));

    let snapshot = RobotTelemetrySnapshot {
        mode: int("mode"),
        gait_type: int("gait_type"),
        body_height: num("body_height"),
        vx: vnum("vx"),
        vy: vnum("vy"),
        vyaw: vnum("vyaw"),
        position: arr("position"),
        foot_force: arr("foot_force"),
        joints: arr("joints"),
        pose_position: arr("pose_position"),
        pose_orientation: arr("pose_orientation"),
        imu,
        battery,
    };

    // An object that carried no usable value at all degrades to None so the UI
    // does not render an empty telemetry panel.
    if snapshot == RobotTelemetrySnapshot::default() {
        None
    } else {
        Some(snapshot)
    }
}

/// PURE extraction of the IMU sub-snapshot. `None` when the block is absent or
/// holds no usable value.
fn parse_imu_snapshot(imu: Option<&serde_json::Value>) -> Option<RobotImuSnapshot> {
    let imu = imu?;
    let num = |k: &str| imu.get(k).and_then(|v| v.as_f64());
    let snapshot = RobotImuSnapshot {
        roll: num("roll"),
        pitch: num("pitch"),
        yaw: num("yaw"),
        quaternion: parse_fixed_f64_array(imu.get("quaternion")),
        temperature: num("temperature"),
    };
    if snapshot == RobotImuSnapshot::default() {
        None
    } else {
        Some(snapshot)
    }
}

/// PURE extraction of the battery sub-snapshot. `None` when absent / empty.
fn parse_battery_snapshot(battery: Option<&serde_json::Value>) -> Option<RobotBatterySnapshot> {
    let battery = battery?;
    let num = |k: &str| battery.get(k).and_then(|v| v.as_f64());
    let snapshot = RobotBatterySnapshot {
        soc: num("soc"),
        voltage: num("voltage"),
        current: num("current"),
        temperature: num("temperature"),
    };
    if snapshot == RobotBatterySnapshot::default() {
        None
    } else {
        Some(snapshot)
    }
}

/// PURE extraction of the rich `actions_meta` descriptor from a `status` result.
/// Absence is a first-class capability-absent case (an older/other robot addon
/// that emits no rich descriptor) → empty vec, NOT an error. Each entry must have
/// a non-empty `kind` and `label`; malformed entries are skipped individually so
/// one bad entry can't drop the whole set. `risk` defaults to "medium" (the safer
/// "needs care" tier) when absent.
fn parse_actions_meta(status: &serde_json::Value) -> Vec<AdvertisedAction> {
    let Some(arr) = status.get("actions_meta").and_then(|v| v.as_array()) else {
        return Vec::new();
    };
    arr.iter()
        .filter_map(|entry| {
            let kind = entry.get("kind").and_then(|v| v.as_str())?.trim();
            let label = entry.get("label").and_then(|v| v.as_str()).unwrap_or(kind);
            if kind.is_empty() {
                return None;
            }
            let risk = entry
                .get("risk")
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty())
                .unwrap_or("medium")
                .to_string();
            let acrobatic = entry
                .get("acrobatic")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let read_only = entry
                .get("read_only")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let params = entry
                .get("params")
                .and_then(|v| v.as_array())
                .map(|ps| {
                    ps.iter()
                        .filter_map(|p| {
                            let name = p.get("name").and_then(|v| v.as_str())?.trim();
                            if name.is_empty() {
                                return None;
                            }
                            Some(AdvertisedActionParam {
                                name: name.to_string(),
                                min: p
                                    .get("min")
                                    .and_then(|v| v.as_f64())
                                    .unwrap_or(f64::NEG_INFINITY),
                                max: p
                                    .get("max")
                                    .and_then(|v| v.as_f64())
                                    .unwrap_or(f64::INFINITY),
                            })
                        })
                        .collect()
                })
                .unwrap_or_default();
            Some(AdvertisedAction {
                kind: kind.to_string(),
                label: label.to_string(),
                risk,
                acrobatic,
                read_only,
                params,
            })
        })
        .collect()
}

/// Last camera_id THIS node advertised for `addon_id` (its robot_id), read from
/// the LOCAL entries of the global registry only. Used to survive a transient
/// status failure without dropping the remote tile. The node filter is mandatory:
/// the global registry also holds peers' robots, and a remote entry with the same
/// robot_id must never be preserved as this node's advertised camera_id (that
/// would feed `local_advertised_robot_cameras` and weaken the owner-side
/// allowlist). `refresh_local_advertisement` writes local entries with
/// `node_id == local_node_id`, so filtering on it is sufficient and exact.
fn last_advertised_camera_id(addon_id: &str, local_node_id: &str) -> Option<String> {
    global()
        .all()
        .into_iter()
        .find(|r| r.robot_id == addon_id && r.node_id == local_node_id)
        .and_then(|r| r.camera_id)
}

/// Sort an advertised-robot list by a stable key (`robot_id`, then `node_id`) so
/// the change-detection comparison in the periodic broadcaster is order-insensitive.
/// `collect_local_robot_addons` does not guarantee a stable order, so comparing the
/// raw `Vec` would spuriously detect a "change" every cycle and rebroadcast to all
/// peers. Sorting both the new and the last-broadcast snapshot makes the comparison
/// a set comparison without allocating a set. PURE.
pub fn sort_advertised(mut robots: Vec<AdvertisedRobot>) -> Vec<AdvertisedRobot> {
    robots.sort_by(|a, b| {
        a.robot_id
            .cmp(&b.robot_id)
            .then_with(|| a.node_id.cmp(&b.node_id))
    });
    robots
}

/// PURE structural equality of two advertised robots, EXCLUDING the volatile
/// `rtt_ms`, the high-rate `telemetry` snapshot AND the per-frame `lidar`
/// availability snapshot (its `frame_seq`/`point_count`/`last_update_ts` change on
/// every voxel frame). Used as the `Updated`-delta trigger so neither RTT jitter,
/// per-tick telemetry churn (imu/velocity/foot force) nor LiDAR frame churn alone
/// re-advertises. All three are still CARRIED in
/// the struct (the dashboard shows them) and refreshed mesh-wide by the periodic
/// anti-drift full ANNOUNCE; they just must not drive a per-tick `ROBOTS_UPDATE`
/// broadcast storm given the ~10 s advertiser cadence. Every other field
/// (id/node/org/camera/status/battery/capabilities) is structural: a real change
/// in any of them re-advertises. `battery_percent` (the coarse bucket) changes
/// slowly, so keeping it in the trigger is safe.
fn robots_structurally_equal(a: &AdvertisedRobot, b: &AdvertisedRobot) -> bool {
    a.robot_id == b.robot_id
        && a.package_id == b.package_id
        && a.kind == b.kind
        && a.node_id == b.node_id
        && a.org_id == b.org_id
        && a.camera_id == b.camera_id
        && a.status == b.status
        && a.battery_percent == b.battery_percent
        && a.capabilities == b.capabilities
        && a.actions_meta == b.actions_meta
        && a.gestures_enabled == b.gestures_enabled
}

/// PURE diff of two advertised-robot snapshots keyed by `robot_id`. Produces the
/// minimal `RobotChange` set the advertiser pushes as `MESH_MSG_ROBOTS_UPDATE`
/// deltas instead of a full snapshot:
///   - present in `new` but not `old` → `Added`
///   - present in both but structurally changed → `Updated`
///   - present in `old` but not `new` → `Removed`
/// Unchanged robots produce nothing. Order-insensitive (keyed lookup), so the
/// caller does not need to sort first for correctness. The `Updated` trigger uses
/// `robots_structurally_equal` (NOT full `==`): a change in volatile `rtt_ms`
/// alone does not emit a delta, preventing a per-tick broadcast storm. The new
/// `rtt_ms` still rides along on any structural `Updated` and on the periodic full
/// ANNOUNCE.
pub fn diff_advertised(old: &[AdvertisedRobot], new: &[AdvertisedRobot]) -> Vec<RobotChange> {
    use std::collections::HashMap;
    let old_by_id: HashMap<&str, &AdvertisedRobot> =
        old.iter().map(|r| (r.robot_id.as_str(), r)).collect();
    let new_by_id: HashMap<&str, &AdvertisedRobot> =
        new.iter().map(|r| (r.robot_id.as_str(), r)).collect();

    let mut changes = Vec::new();
    for robot in new {
        match old_by_id.get(robot.robot_id.as_str()) {
            None => changes.push(RobotChange::Added(robot.clone())),
            Some(prev) if !robots_structurally_equal(prev, robot) => {
                changes.push(RobotChange::Updated(robot.clone()))
            }
            Some(_) => {}
        }
    }
    for robot in old {
        if !new_by_id.contains_key(robot.robot_id.as_str()) {
            changes.push(RobotChange::Removed(robot.robot_id.clone()));
        }
    }
    changes
}

/// PURE extraction of a non-empty `camera_id` from a `status` tool result.
fn parse_status_camera_id(status: &serde_json::Value) -> Option<String> {
    status
        .get("camera_id")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .map(|s| s.to_string())
}

/// Process-global handle to the pieces `dispatch_robot_action` needs that are NOT
/// on a WASM host-function's `AddonState` (the iroh mesh manager, the addon
/// manager, and this node's id). Wired once at startup next to the mesh command
/// executor's `ServiceActionContext`, so the `robot_dispatch_v1` host function
/// can route a controller action without threading AppState into every host call.
#[derive(Clone)]
pub struct RobotDispatchContext {
    pub iroh: Arc<crate::mesh::iroh_manager::IrohMeshManager>,
    pub addon_manager: Arc<crate::addon::AddonManager>,
    pub local_node_id: String,
}

static DISPATCH_CTX: OnceLock<RwLock<Option<RobotDispatchContext>>> = OnceLock::new();

fn dispatch_ctx_cell() -> &'static RwLock<Option<RobotDispatchContext>> {
    DISPATCH_CTX.get_or_init(|| RwLock::new(None))
}

/// Install the global dispatch context (startup wiring). Replaces any prior value
/// so a re-init (e.g. test harness) does not leave a stale node id behind.
pub fn set_dispatch_context(ctx: RobotDispatchContext) {
    *dispatch_ctx_cell().write() = Some(ctx);
}

/// Snapshot of the dispatch context, or `None` before startup wired it.
pub fn dispatch_context() -> Option<RobotDispatchContext> {
    dispatch_ctx_cell().read().clone()
}

/// `local_gesture_robots` for this node; empty until the mesh context is wired
/// (no robot can be advertised as owned before that anyway).
pub fn local_gesture_cameras() -> Vec<(String, String)> {
    match dispatch_context() {
        Some(ctx) => global().local_gesture_robots(&ctx.local_node_id),
        None => Vec::new(),
    }
}

/// High-level entry used by the `robot_dispatch_v1` host function: build the real
/// `MeshRobotSender` from the global context and run the shared router. Returns
/// `None` only when the context is not wired yet (caller maps that to an ABI
/// failure) - every robot-level outcome is a `Some(RobotControlResponse)`.
pub async fn dispatch_robot_action_global(
    action: RobotAction,
    robot_id: &str,
    actor_user_id: &str,
    org_id: &str,
    db: &DbPool,
) -> Option<RobotControlResponse> {
    let ctx = dispatch_context()?;
    let sender = MeshRobotSender::new(ctx.iroh.clone());
    Some(
        dispatch_robot_action(
            action,
            robot_id,
            actor_user_id,
            org_id,
            db,
            &ctx.addon_manager,
            &ctx.local_node_id,
            &sender,
        )
        .await,
    )
}

/// Where a `robot_id` lives. `Local` → this node owns it; `Remote` → a single
/// other node advertises it; `Unknown` → nobody advertises it, OR it is
/// ambiguous (2+ different nodes advertise the same id - never guess).
#[derive(Debug, Clone, PartialEq)]
pub enum RobotOwner {
    Local,
    Remote(String),
    Unknown,
}

/// PURE owner selection over a list of advertised robots (no mesh, no DB). Used
/// by `resolve_robot_owner` and directly unit-testable.
///
/// 1. If the LOCAL node advertises `robot_id` → `Local`.
/// 2. Else collect the DISTINCT remote node ids advertising it (exact instance id
///    OR unambiguous package/base id). Exactly one → `Remote`. None → `Unknown`.
///    2+ distinct nodes → `Unknown` (ambiguous; the caller warns).
pub fn select_robot_owner(
    advertised: &[AdvertisedRobot],
    robot_id: &str,
    local_node_id: &str,
) -> RobotOwner {
    let matches = |r: &AdvertisedRobot| -> bool {
        if r.robot_id == robot_id {
            return true;
        }
        let base = if r.package_id.is_empty() {
            r.robot_id.as_str()
        } else {
            r.package_id.as_str()
        };
        base == robot_id
    };

    if advertised
        .iter()
        .any(|r| r.node_id == local_node_id && matches(r))
    {
        return RobotOwner::Local;
    }

    let mut remote_nodes: Vec<&str> = advertised
        .iter()
        .filter(|r| r.node_id != local_node_id && matches(r))
        .map(|r| r.node_id.as_str())
        .collect();
    remote_nodes.sort_unstable();
    remote_nodes.dedup();

    match remote_nodes.as_slice() {
        [only] => RobotOwner::Remote((*only).to_string()),
        [] => RobotOwner::Unknown,
        _ => RobotOwner::Unknown,
    }
}

/// Resolve the owner of `robot_id`. Ownership means PHYSICALLY CONNECTED, which
/// is surfaced as an advertisement: a node only advertises a robot it can prove is
/// online (see `refresh_local_advertisement`). So ownership is decided PURELY over
/// the advertised registry via `select_robot_owner` - `Local` iff THIS node
/// advertises the robot online, never merely because the addon is installed (an
/// installed-but-offline node must route control to whoever holds the link). An
/// ambiguous match (2+ nodes advertise the same id) warns and returns `Unknown`.
///
/// `db` is unused here intentionally: the installed-based DB check is the wrong
/// signal for ownership; the INSTALLED addon is still resolved later by the
/// Local-execute path and the receiver (which run only after ownership is known).
pub fn resolve_robot_owner(_db: &DbPool, local_node_id: &str, robot_id: &str) -> RobotOwner {
    let advertised = global().all();
    let owner = select_robot_owner(&advertised, robot_id, local_node_id);
    if owner == RobotOwner::Unknown {
        let remote = advertised
            .iter()
            .filter(|r| r.node_id != local_node_id)
            .filter(|r| {
                r.robot_id == robot_id
                    || (if r.package_id.is_empty() {
                        r.robot_id.as_str()
                    } else {
                        r.package_id.as_str()
                    }) == robot_id
            })
            .count();
        if remote > 1 {
            warn!(
                robot = %robot_id,
                "robot dispatch: multiple nodes advertise the same robot id; refusing to pick one"
            );
        }
    }
    owner
}

/// Wall-clock milliseconds since the epoch.
fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// Build a fresh `RobotControlRequest`: a new `command_id` (uuid), `issued_at_ms`
/// = now, an expiry window sized to the action (`Move` ≤ `MAX_MOVE_DURATION_MS`,
/// others `DEFAULT_COMMAND_WINDOW_MS`), and the SENDER-side velocity clamp
/// (`action.sanitized(MAX_VELOCITY)`) as defense-in-depth - the receiver clamps
/// again to its own `[robot.safety]`. Returns `Err(RejectReason::Malformed)` if the
/// action carries a non-finite numeric param (NaN/inf is rejected, never coerced),
/// so a bad command is stopped at the sender too. Pure (apart from uuid/clock).
pub fn build_request(
    action: RobotAction,
    robot_id: &str,
    actor_user_id: &str,
    org_id: &str,
) -> Result<RobotControlRequest, RejectReason> {
    let issued_at_ms = now_ms();
    let window = match action {
        RobotAction::Move { .. } => MAX_MOVE_DURATION_MS,
        _ => DEFAULT_COMMAND_WINDOW_MS,
    };
    Ok(RobotControlRequest {
        robot_id: robot_id.to_string(),
        org_id: org_id.to_string(),
        command_id: uuid::Uuid::new_v4().to_string(),
        actor_user_id: actor_user_id.to_string(),
        action: action.sanitized(MAX_VELOCITY)?,
        issued_at_ms,
        expires_at_ms: issued_at_ms.saturating_add(window),
    })
}

/// Force every advertised robot's `node_id` to the transport-authenticated
/// sender. A node only legitimately advertises its OWN robots, so the per-robot
/// `node_id` is never trusted from the wire: a trusted peer could otherwise embed
/// a victim node's id in an `AdvertisedRobot` and have `remote_camera_owner`
/// later trust that self-claimed id as the camera owner. Normalizing at the
/// receive site guarantees the registry can never hold a robot whose `node_id`
/// differs from the peer that announced it. Mirrors `refresh_local_advertisement`,
/// which sets `node_id = local_node_id` for locally owned robots. PURE.
pub fn normalize_advertised_node_id(
    mut robots: Vec<AdvertisedRobot>,
    sender_node_id: &str,
) -> Vec<AdvertisedRobot> {
    for robot in &mut robots {
        robot.node_id = sender_node_id.to_string();
    }
    robots
}

/// Bind an announce to its transport-authenticated sender: a trusted node must
/// not advertise robots on behalf of another node id. Returns the registry key
/// to use (the transport `from_node_id`) only when the self-claimed payload
/// `from_node_id` matches it AND it is not our own echo; otherwise `None` (drop).
/// PURE - mirrors the pipeline receive-handler guard for unit testing.
pub fn bind_announce_sender<'a>(
    payload_from_node_id: &str,
    transport_from_node_id: &'a str,
    local_node_id: &str,
) -> Option<&'a str> {
    if payload_from_node_id == local_node_id {
        return None;
    }
    if payload_from_node_id != transport_from_node_id {
        return None;
    }
    Some(transport_from_node_id)
}

/// Outbound trust gate decision (PURE). Given whether the target node is
/// currently trusted, returns `Some(rejected(UntrustedPeer))` when the send must
/// be refused, or `None` when it may proceed. Keeps the trust→reject mapping
/// unit-testable without a live mesh handle.
pub fn gate_untrusted_send(target_trusted: bool) -> Option<RobotControlResponse> {
    if target_trusted {
        None
    } else {
        Some(RobotControlResponse::rejected(RejectReason::UntrustedPeer))
    }
}

/// The mesh-send dependency, abstracted so the routing decision is testable with
/// a fake. The real impl forwards the CBOR-encoded request to the owning node as
/// `MeshCommandType::RobotControl` and decodes the `RobotControlResult`.
#[async_trait::async_trait]
pub trait RobotCommandSender: Send + Sync {
    /// Send `request` to `node_id`'s receiver and return its response. A
    /// transport-level failure is `Err`; a robot-level refusal is a successful
    /// `RobotControlResponse` carrying `rejected`/`error`.
    async fn send_remote(
        &self,
        node_id: &str,
        request: &RobotControlRequest,
    ) -> anyhow::Result<RobotControlResponse>;
}

/// Production `RobotCommandSender` over the iroh mesh.
pub struct MeshRobotSender {
    mesh: Arc<crate::mesh::iroh_manager::IrohMeshManager>,
}

impl MeshRobotSender {
    pub fn new(mesh: Arc<crate::mesh::iroh_manager::IrohMeshManager>) -> Self {
        Self { mesh }
    }
}

#[async_trait::async_trait]
impl RobotCommandSender for MeshRobotSender {
    async fn send_remote(
        &self,
        node_id: &str,
        request: &RobotControlRequest,
    ) -> anyhow::Result<RobotControlResponse> {
        // Outbound trust gate: never send a robot command to a node we no longer
        // trust. A stale/revoked owner entry (until the registry cleanup lands)
        // must not receive a command - refuse before touching the wire.
        if let Some(rejection) = gate_untrusted_send(self.mesh.is_trusted(node_id)) {
            warn!(node = %node_id, "robot dispatch: target node untrusted - refusing send");
            return Ok(rejection);
        }
        let mut request_cbor = Vec::new();
        ciborium::ser::into_writer(request, &mut request_cbor)
            .map_err(|e| anyhow::anyhow!("encode robot control request: {e}"))?;
        let response = self
            .mesh
            .send_command(
                node_id,
                tentaflow_protocol::mesh::MeshCommandType::RobotControl { request_cbor },
            )
            .await?;
        if !response.ok {
            return Err(anyhow::anyhow!(
                "remote robot control failed: {}",
                response
                    .error
                    .unwrap_or_else(|| "unknown error".to_string())
            ));
        }
        match response.payload {
            tentaflow_protocol::mesh::MeshCommandResponsePayload::RobotControlResult {
                result_cbor,
            } => ciborium::de::from_reader(&result_cbor[..])
                .map_err(|e| anyhow::anyhow!("decode robot control response: {e}")),
            _ => Err(anyhow::anyhow!(
                "remote robot control returned unexpected payload"
            )),
        }
    }
}

/// The core SENDER router. Builds a fresh request, resolves the owner, and:
///   - Local → executes via the SAME local path the receiver uses
///     (`resolve_robot_addon` + `PermissionMatrix::has_permission` + `plan_execution`
///     + `execute_robot_call`), so sender(local) and receiver share ONE impl.
///   - Remote → sends the CBOR request to the owning node via `sender`.
///   - Unknown → `RobotControlResponse::rejected(UnknownRobot)`.
///
/// The local execute runs on a blocking thread (wasmtime). The `sender` is the
/// only mesh dependency, so the whole routing decision is unit-testable with a
/// fake sender + an in-memory advertisement set.
pub async fn dispatch_robot_action(
    action: RobotAction,
    robot_id: &str,
    actor_user_id: &str,
    org_id: &str,
    db: &DbPool,
    addon_manager: &Arc<crate::addon::AddonManager>,
    local_node_id: &str,
    sender: &dyn RobotCommandSender,
) -> RobotControlResponse {
    let request = match build_request(action, robot_id, actor_user_id, org_id) {
        Ok(req) => req,
        Err(reason) => return RobotControlResponse::rejected(reason),
    };

    match resolve_robot_owner(db, local_node_id, robot_id) {
        RobotOwner::Local => execute_local(&request, db, addon_manager).await,
        RobotOwner::Remote(node_id) => match sender.send_remote(&node_id, &request).await {
            Ok(resp) => resp,
            Err(e) => RobotControlResponse::failed(e.to_string()),
        },
        RobotOwner::Unknown => RobotControlResponse::rejected(RejectReason::UnknownRobot),
    }
}

/// Execute a request whose robot is owned by THIS node, reusing the receiver's
/// exact resolve → authorize → plan → execute pipeline (no duplication: it calls
/// the same `resolve_robot_addon`, `PermissionMatrix::has_permission`,
/// `plan_execution` and `execute_robot_call`).
async fn execute_local(
    request: &RobotControlRequest,
    db: &DbPool,
    addon_manager: &Arc<crate::addon::AddonManager>,
) -> RobotControlResponse {
    let resolved = crate::mesh::command_executor::resolve_robot_addon(db, &request.robot_id);
    let authorized = crate::services::rbac::permissions::PermissionMatrix::global()
        .has_permission(
            db,
            &request.actor_user_id,
            &request.org_id,
            request.action.required_permission(),
        )
        .unwrap_or(false);

    let plan = match plan_execution(request, resolved.as_ref(), authorized) {
        Ok(plan) => plan,
        Err(reason) => return RobotControlResponse::rejected(reason),
    };

    let addon_manager = addon_manager.clone();
    let plan_for_exec = plan.clone();
    let read_only = request.action.is_read_only();
    let exec = tokio::task::spawn_blocking(move || {
        crate::mesh::robot_control::execute_robot_call(&addon_manager, &plan_for_exec, read_only)
    })
    .await;

    match exec {
        Ok(resp) => {
            if resp.ok {
                apply_accepted_action(&request.robot_id, &request.action);
                if !read_only && !request.action.is_setting() {
                    note_manual_control(&request.robot_id);
                }
            }
            resp
        }
        Err(e) => RobotControlResponse::failed(format!("robot control task failed: {e}")),
    }
}

/// Reflect an accepted setting toggle in this node's cached robot entry at once.
/// Runs on the node that owns the robot (so its gesture engine stops reacting the
/// moment gestures are switched off) and on the node the operator used (so its
/// dashboard does not show the old value until the next ~10 s refresh).
pub fn apply_accepted_action(robot_id: &str, action: &RobotAction) {
    match action {
        RobotAction::LidarOn => global().set_lidar_enabled(robot_id, true),
        RobotAction::LidarOff => global().set_lidar_enabled(robot_id, false),
        RobotAction::GesturesOn => global().set_gestures_enabled(robot_id, true),
        RobotAction::GesturesOff => global().set_gestures_enabled(robot_id, false),
        _ => {}
    }
}

fn manual_controls() -> &'static dashmap::DashMap<String, std::time::Instant> {
    static M: OnceLock<dashmap::DashMap<String, std::time::Instant>> = OnceLock::new();
    M.get_or_init(dashmap::DashMap::new)
}

/// Remember that an operator just moved this robot by hand.
fn note_manual_control(robot_id: &str) {
    manual_controls().insert(robot_id.to_string(), std::time::Instant::now());
}

/// True when an operator moved the robot within `window` - an automatic reaction
/// (a gesture answer) must not cut into manual driving.
pub fn manual_control_within(robot_id: &str, window: std::time::Duration) -> bool {
    manual_controls()
        .get(robot_id)
        .is_some_and(|t| t.elapsed() < window)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ad(robot_id: &str, package_id: &str, node_id: &str) -> AdvertisedRobot {
        AdvertisedRobot {
            robot_id: robot_id.to_string(),
            package_id: package_id.to_string(),
            kind: Some("quadruped".to_string()),
            node_id: node_id.to_string(),
            org_id: "org-1".to_string(),
            camera_id: None,
            status: "online".to_string(),
            battery_percent: Some(80.0),
            rtt_ms: Some(12),
            capabilities: vec!["move".to_string(), "sit".to_string()],
            actions_meta: Vec::new(),
            telemetry: None,
            lidar: None,
            gestures_enabled: false,
        }
    }

    // ----- gesture reactions -----

    // ----- status camera_id extraction (PURE) -----

    // ----- status online + camera parse (PURE) -----

    // ----- resolver selection (PURE) -----

    // ----- request building -----

    // ----- routing decision via a fake sender -----

    // ----- announce transport (cbor roundtrip + receive-handler logic) -----

    /// Wire-compat: an announce from an OLD peer (no `org_id` field) decodes with
    /// `org_id` defaulting to empty, so a new node never fails to decode it.
    #[test]
    fn advertised_robot_decodes_legacy_without_org_id() {
        #[derive(Serialize)]
        struct LegacyRobot {
            robot_id: String,
            package_id: String,
            kind: Option<String>,
            node_id: String,
            camera_id: Option<String>,
        }
        let legacy = LegacyRobot {
            robot_id: "go2".to_string(),
            package_id: "go2".to_string(),
            kind: Some("quadruped".to_string()),
            node_id: "node-b".to_string(),
            camera_id: Some("cam-x".to_string()),
        };
        let bytes = crate::mesh::cbor::encode(&legacy).expect("encode legacy");
        let back: AdvertisedRobot = crate::mesh::cbor::decode(&bytes).expect("decode legacy");
        assert_eq!(back.org_id, "");
        assert_eq!(back.camera_id.as_deref(), Some("cam-x"));
        assert_eq!(back.robot_id, "go2");
        // New telemetry fields default when absent on the wire (ciborium
        // APPEND-AT-END rule), so a new node never fails to decode an old peer.
        assert_eq!(back.status, "");
        assert_eq!(back.battery_percent, None);
        assert_eq!(back.rtt_ms, None);
        assert!(back.capabilities.is_empty());
    }

    // ----- telemetry parse (PURE) -----

    // ----- LiDAR availability snapshot (PURE) -----

    // ----- diff_advertised (PURE) -----

    // ----- registry apply_change (mirrors MeshServicesRegistry::apply_change) -----

    // ----- FIX 3: announce identity binding -----

    #[test]
    fn bind_announce_drops_spoofed_sender() {
        // A trusted node-b advertising robots "on behalf of" node-c is dropped.
        assert_eq!(bind_announce_sender("node-c", "node-b", "node-local"), None);
    }

    // ----- FIX 2: outbound trust gate -----

    #[test]
    fn untrusted_target_is_rejected_without_sending() {
        let rejection = gate_untrusted_send(false).expect("untrusted must reject");
        assert_eq!(rejection.rejected, Some(RejectReason::UntrustedPeer));
        assert!(!rejection.ok);
    }

    // ----- P1-1: per-robot node_id spoofing in RobotsAnnounce -----

    #[test]
    fn normalize_overwrites_spoofed_per_robot_node_id() {
        // A trusted peer "node-b" announces a robot that self-claims a victim
        // node id ("node-victim"). Normalization must overwrite every robot's
        // node_id with the transport-authenticated sender, so the registry can
        // never trust a spoofed owner for `remote_camera_owner`.
        let spoofed = vec![
            ad("go2-garage", "go2", "node-victim"),
            ad("spot-1", "spot", "node-other"),
        ];
        let normalized = normalize_advertised_node_id(spoofed, "node-b");
        assert!(
            normalized.iter().all(|r| r.node_id == "node-b"),
            "every advertised robot must be re-owned to the transport sender"
        );

        // And the resolver then attributes ownership to the real sender, not the
        // spoofed claim.
        assert_eq!(
            select_robot_owner(&normalized, "go2-garage", "node-local"),
            RobotOwner::Remote("node-b".to_string())
        );
    }

    // ----- P1-2: last-known camera lookup is node-scoped -----

    // ----- CHANGE 2: ownership = advertised(online), not installed -----
}
