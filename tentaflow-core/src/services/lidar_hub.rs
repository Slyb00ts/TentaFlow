// =============================================================================
// File: services/lidar_hub.rs
// Purpose: LidarStreamHub - the L2 in-memory fan-out point for canonical LiDAR
//          frames. It owns the LATEST-frame-per-robot storage plus a per-robot
//          notify (tokio watch) so future subscribers (the push stream / the
//          cross-node relay in L3) wake on a new frame without polling. Latest-
//          wins: only the newest frame per robot is retained, so memory and the
//          notify channel stay bounded regardless of frame rate.
//
//          Keyed by `robot_id`, which for the go2 addon equals `addon_id` (one
//          robot per install; the host advertises `robot_id = addon_id`). The
//          publishing WASM INSTANCE id is deliberately NOT part of the key: a
//          robot's frame must survive pooled-worker churn / restart and be found
//          by a consumer that only knows the robot_id, never the runtime UUID.
//
//          INVARIANT (why a bare robot_id key cannot collide across orgs): the
//          addon-install id is globally unique with a single owner org. It is
//          minted in `addon::lifecycle::unique_instance_id` as
//          `{package_id}-{uuidv4[..8]}` with a DB-uniqueness retry, and a robot
//          row is single-org. So `robot_id == addon_id` never names two different
//          robots in different tenants; the publish host-fn (which only has the
//          caller's `addon_id`, not its org) can key by the bare id safely, and
//          org-scoping at the consumption layer (`enforce_lidar_subscribe`) is
//          sufficient. Do NOT add org to the key - it is redundant for an
//          invariant that already holds and the publisher has no org to thread.
// =============================================================================

use std::sync::OnceLock;

use bytes::Bytes;
use dashmap::DashMap;
use tokio::sync::watch;

/// Per-robot slot: the latest retained canonical frame plus the notify sender.
/// The watched value is the latest `frame_seq` - a subscriber wakes on a change,
/// then pulls the bytes via `latest()` (latest-wins; no per-frame queue, so a
/// slow subscriber can never build backpressure, it just sees the newest frame).
struct RobotSlot {
    frame: Bytes,
    notify: watch::Sender<u32>,
}

/// Process-wide hub. `slots` maps `robot_id` → its latest frame + notify. The
/// notify is created lazily on first publish OR first subscribe, so a subscriber
/// that arrives before the robot has ever published still gets a live receiver
/// (it observes the initial seq 0 and waits for the first real frame).
pub struct LidarStreamHub {
    slots: DashMap<String, RobotSlot>,
}

impl LidarStreamHub {
    fn new() -> Self {
        Self {
            slots: DashMap::new(),
        }
    }

    /// Process-wide singleton hub.
    pub fn global() -> &'static LidarStreamHub {
        static INSTANCE: OnceLock<LidarStreamHub> = OnceLock::new();
        INSTANCE.get_or_init(LidarStreamHub::new)
    }

    /// Store the latest frame for `robot_id` (latest-wins) and notify subscribers
    /// with its `frame_seq`. The frame bytes are the canonical L1 layout
    /// (`LidarFrameHeader` + packed f32); the caller validates the header BEFORE
    /// publishing, so the hub never has to parse the body. Creates the per-robot
    /// notify channel lazily on first publish.
    ///
    /// Uses a single atomic `entry()` so publish converges on the SAME slot a
    /// concurrent `subscribe()` may have just created: without this, a publish
    /// could see `None`, then `insert()` a fresh slot that replaces the one a
    /// subscriber already holds a receiver from - dropping that sender closes the
    /// subscriber's channel before it ever sees the first frame.
    pub fn publish(&self, robot_id: &str, frame_seq: u32, frame: Bytes) {
        // Mutate the stored bytes and CLONE the (cheap) watch::Sender under the
        // entry guard, but DO NOT send while holding it. `watch::Sender::send()`
        // takes the watch's internal write lock, which blocks behind any
        // outstanding `Receiver::borrow()` read-guard. A consumer that holds a
        // borrow and then calls `latest()` (a DashMap read on the same shard)
        // while we hold the entry guard and wait on `send()` would form a lock
        // cycle. Sending the notify AFTER the guard drops breaks that cycle.
        let sender = {
            let entry = self
                .slots
                .entry(robot_id.to_string())
                .and_modify(|slot| {
                    slot.frame = frame.clone();
                })
                .or_insert_with(|| {
                    let (notify, _rx) = watch::channel(frame_seq);
                    RobotSlot {
                        frame: frame.clone(),
                        notify,
                    }
                });
            entry.notify.clone()
        };
        // A watch send error means there are no receivers; that is fine - the
        // latest frame is still retained for a future subscriber/pull.
        let _ = sender.send(frame_seq);
    }

    /// Read the latest retained frame for `robot_id`, if any.
    pub fn latest(&self, robot_id: &str) -> Option<Bytes> {
        self.slots.get(robot_id).map(|s| s.frame.clone())
    }

    /// Subscribe to new-frame notifications for `robot_id`. The watched value is
    /// the latest `frame_seq`; on a change the subscriber calls `latest()` to pull
    /// the newest bytes. Creates the per-robot slot lazily (with an empty frame)
    /// if the robot has not published yet, so a subscriber can attach first.
    pub fn subscribe(&self, robot_id: &str) -> watch::Receiver<u32> {
        // Single atomic `entry()` so subscribe converges on the SAME slot a
        // concurrent `publish()` may create: if we did a get-then-insert, a
        // publish could replace the slot between our miss and our insert,
        // handing back a receiver on an already-dead sender. First subscriber
        // before any publish seeds an empty frame at seq 0 - `latest()` returns
        // empty Bytes until the first publish (consumer treats it as "no frame
        // yet" because the header decode fails).
        // Clone the (cheap) watch::Sender under the entry guard, drop the guard,
        // THEN call `.subscribe()` on the clone. `.subscribe()` takes the watch's
        // internal lock; holding the DashMap entry guard across it would let it
        // block behind an outstanding `Receiver::borrow()` whose holder is itself
        // waiting on this shard, forming a lock cycle. No DashMap guard may be
        // held across a watch send/subscribe call.
        let sender = {
            let entry = self.slots.entry(robot_id.to_string()).or_insert_with(|| {
                let (notify, _rx) = watch::channel(0);
                RobotSlot {
                    frame: Bytes::new(),
                    notify,
                }
            });
            entry.notify.clone()
        };
        sender.subscribe()
    }

    /// Drop a robot's slot (latest frame + notify). Called when the robot's last
    /// instance is gone or the addon is uninstalled. Existing subscribers observe
    /// the sender closing (their `changed()` resolves with an error) and stop.
    pub fn remove(&self, robot_id: &str) {
        self.slots.remove(robot_id);
    }
}
