// =============================================================================
// File: services/lidar_push.rs - local robot LiDAR push source for the StreamHub
// =============================================================================
//
// A `BinaryStreamSource` that turns the L2 `LidarStreamHub` (latest-frame-per-
// robot + watch notify) into a pushed binary stream on the generic StreamHub
// rails - the SAME path camera video uses. A browser subscribes to
// `lidar:<robot_id>` via the generic `StreamSubscribeRequest` handler and
// receives each canonical L1 frame as a `StreamFrame` - the real-time PUSH path
// that replaced the former on-demand poll.
//
// LiDAR frames are self-describing (36-byte `LidarFrameHeader` + packed f32), so
// there is no fMP4-style codec preamble: `init_segment` carries the CURRENT
// latest frame so a fresh subscriber renders immediately instead of waiting for
// the next ~200ms publish tick, and `mime_type` is raw `application/octet-stream`.
//
// Lifecycle (mirrors `camera_relay::source`): the StreamHub factory builds the
// source and spawns ONE pump task holding only a `Weak<Self>`, so the hub owns
// the source's refcount. The pump seeds the current latest frame, then loops on
// the hub's `watch::Receiver` and broadcasts every newer frame (latest-wins -
// real-time 3D wants the freshest frame, not a backlog). When the last
// subscriber drops, the hub drops its `Arc<Self>`; `Drop` aborts the pump task
// and the next `Weak::upgrade` would fail anyway - no self-retaining cycle.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Weak};
use std::time::{SystemTime, UNIX_EPOCH};

use async_trait::async_trait;
use bytes::Bytes;
use parking_lot::Mutex;
use tentaflow_sdk_spec::{
    LIDAR_FLAGS_OFFSET, LIDAR_FLAG_LZ4_BODY, LIDAR_HEADER_LEN, LIDAR_HOST_SEND_US_OFFSET,
};
use tokio::sync::broadcast;

use crate::services::lidar_hub::LidarStreamHub;
use crate::services::stream_hub::{BinaryStreamSource, BROADCAST_CAPACITY};

/// Prepare a canonical frame for the wire: LZ4-compress the body (LOSSLESS, on top
/// of whatever layout the addon used) and stamp `host_send_us` into the fixed
/// header, just before broadcast. Compression happens HERE, in the native host, so
/// the metered addon tick never pays for it, and it shrinks the dominant
/// host→browser hop. The 44-byte header stays uncompressed so this can stamp the
/// send time and the browser can size the inflate buffer from `point_count`+layout.
///
/// Adaptive: only ships compressed when it actually shrinks (sparse/tiny frames
/// can grow under LZ4), otherwise the body is sent as-is with the flag clear.
///
/// The hub hands out the SAME `Bytes` the addon produced (`host_send_us == 0`), so
/// we always build an owned buffer here - mutating the shared frame in place would
/// corrupt the hub's retained copy for other subscribers / late joiners. Frames
/// shorter than the header (should never happen) are passed through unchanged.
pub(crate) fn prepare_wire_frame(frame: &Bytes) -> Bytes {
    if frame.len() < LIDAR_HEADER_LEN {
        return frame.clone();
    }
    let body = &frame[LIDAR_HEADER_LEN..];
    let compressed = lz4_flex::block::compress(body);
    let mut buf = Vec::with_capacity(LIDAR_HEADER_LEN + body.len().min(compressed.len()));
    buf.extend_from_slice(&frame[..LIDAR_HEADER_LEN]);
    if compressed.len() < body.len() {
        buf.extend_from_slice(&compressed);
        buf[LIDAR_FLAGS_OFFSET] |= LIDAR_FLAG_LZ4_BODY;
    } else {
        buf.extend_from_slice(body);
    }
    let now_us = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_micros() as i64)
        .unwrap_or(0);
    buf[LIDAR_HOST_SEND_US_OFFSET..LIDAR_HOST_SEND_US_OFFSET + 8]
        .copy_from_slice(&now_us.to_le_bytes());
    Bytes::from(buf)
}

/// Canonical LiDAR frames are self-describing, so the wire is opaque bytes; the
/// browser parses the 36-byte header itself rather than trusting this string.
const LIDAR_MIME: &str = "application/octet-stream";

/// Local-robot LiDAR push source. Republishes a robot's canonical frames from
/// the `LidarStreamHub` into the StreamHub broadcast for that robot.
///
/// `init_segment()` returns the latest retained frame so a new subscriber starts
/// rendering at once. Subsequent frames fan out via `broadcast` (latest-wins).
pub struct LocalLidarStreamSource {
    stream_id: String,
    robot_id: String,
    /// `None` once the source has terminally failed (the robot's slot was
    /// removed): `chunk_broadcaster` reports that so subscribe fails cleanly
    /// instead of registering a hung empty stream. Live sources return `Some`.
    chunks_tx: Mutex<Option<broadcast::Sender<Bytes>>>,
    /// Set true on terminal teardown; gates duplicate teardown.
    terminal: AtomicBool,
    pump_task: Mutex<Option<tokio::task::JoinHandle<()>>>,
}

impl std::fmt::Debug for LocalLidarStreamSource {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LocalLidarStreamSource")
            .field("stream_id", &self.stream_id)
            .field("terminal", &self.terminal.load(Ordering::Acquire))
            .finish()
    }
}

impl LocalLidarStreamSource {
    /// Construct the source for `robot_id` and start the pump task. The StreamHub
    /// stream id is `lidar:<robot_id>`.
    pub fn new(robot_id: String) -> Arc<Self> {
        let (chunks_tx, _rx) = broadcast::channel(BROADCAST_CAPACITY);
        let source = Arc::new(Self {
            stream_id: format!("lidar:{}", robot_id),
            robot_id: robot_id.clone(),
            chunks_tx: Mutex::new(Some(chunks_tx)),
            terminal: AtomicBool::new(false),
            pump_task: Mutex::new(None),
        });
        // Attach the watch receiver SYNCHRONOUSLY, before spawning the pump. If we
        // subscribed inside the spawned task, a `LidarStreamHub::remove()` landing
        // between source creation and the task's first poll would let the pump's
        // own `subscribe()` lazily recreate an empty slot - the pump would then
        // wait forever on a slot nobody publishes to instead of going terminal.
        // Subscribing here closes that window: the receiver observes the existing
        // slot (or the lazily-created one) and any subsequent remove() closes it.
        let rx = LidarStreamHub::global().subscribe(&robot_id);
        // The pump holds a Weak - not an Arc - so the source's refcount is owned
        // solely by the hub. When the hub drops it (last subscriber gone), the
        // pump can no longer upgrade and exits (Drop also aborts it immediately).
        let weak = Arc::downgrade(&source);
        let task = tokio::spawn(spawn_pump(weak, robot_id, rx));
        *source.pump_task.lock() = Some(task);
        source
    }

    /// Mark the source terminally failed: drop the broadcast sender so live
    /// receivers observe `Closed`. Idempotent.
    fn mark_terminal(&self) {
        self.terminal.store(true, Ordering::Release);
        *self.chunks_tx.lock() = None;
    }

    /// Broadcast a frame if there is still a live sender. A send error only means
    /// zero live subscribers; the pump keeps running so a late subscriber still
    /// gets live frames (and the hub will evict the source once the count hits 0).
    fn broadcast(&self, frame: Bytes) {
        if let Some(tx) = self.chunks_tx.lock().as_ref() {
            let _ = tx.send(frame);
        }
    }
}

/// Pump task body. Holds only a `Weak<LocalLidarStreamSource>` plus the robot id
/// and a watch `Receiver` attached SYNCHRONOUSLY in `new()` (no subscribe gap, so
/// a removal can never be missed), so it never keeps the source alive. Seeds the
/// current latest frame, then wakes on every `LidarStreamHub` notify and
/// broadcasts the newer frame. Exits when the hub drops the source (upgrade
/// fails) or the robot's slot is removed (watch sender closed) - in the latter
/// case it marks the source terminal first.
async fn spawn_pump(
    source: Weak<LocalLidarStreamSource>,
    robot_id: String,
    mut rx: tokio::sync::watch::Receiver<u32>,
) {
    let hub = LidarStreamHub::global();

    // Seed the current latest frame so the first subscriber renders immediately.
    // A brand-new robot may have no frame yet (empty slot at seq 0); skip until
    // the first real frame arrives. `init_segment()` also returns this latest for
    // subscribers that attach after the source is already live.
    if let Some(frame) = hub.latest(&robot_id) {
        if !frame.is_empty() {
            let Some(src) = source.upgrade() else {
                return;
            };
            src.broadcast(prepare_wire_frame(&frame));
        }
    }

    loop {
        // `changed()` resolves on a new `frame_seq` notify, or errors when the
        // robot's slot (and its watch sender) is removed - a terminal condition.
        if rx.changed().await.is_err() {
            if let Some(src) = source.upgrade() {
                src.mark_terminal();
            }
            return;
        }
        // Upgrade per wake: if the hub dropped the source (last subscriber gone)
        // the pump exits here rather than broadcasting into a dead source.
        let Some(src) = source.upgrade() else {
            return;
        };
        // Latest-wins: pull the newest retained bytes, not a per-frame queue. A
        // slow subscriber can never build backpressure - it just sees the freshest
        // frame (lag is handled by the broadcast `Lagged` path upstream).
        if let Some(frame) = hub.latest(&robot_id) {
            if !frame.is_empty() {
                crate::services::pipeline_rate::note("lidar.push", &robot_id, 1);
                src.broadcast(prepare_wire_frame(&frame));
            }
        }
    }
}

#[async_trait]
impl BinaryStreamSource for LocalLidarStreamSource {
    fn id(&self) -> &str {
        &self.stream_id
    }

    fn mime_type(&self) -> &str {
        LIDAR_MIME
    }

    async fn init_segment(&self) -> Option<Bytes> {
        // The latest retained frame IS the seed: there is no codec preamble, so a
        // new subscriber's "init" is simply the current frame, delivered before
        // the live broadcast so it renders without waiting for the next tick.
        // `None` (robot has not published) is valid: the handler tolerates a
        // missing init and the subscriber waits for the first broadcast frame.
        LidarStreamHub::global()
            .latest(&self.robot_id)
            .filter(|b| !b.is_empty())
            .map(|b| prepare_wire_frame(&b))
    }

    fn chunk_broadcaster(&self) -> Option<broadcast::Sender<Bytes>> {
        self.chunks_tx.lock().clone()
    }

    fn dynamic_init(&self) -> bool {
        // Latest-wins self-describing stream: every subscriber's init is the
        // CURRENT frame, not a fixed codec preamble. A late joiner must get a
        // fresh `init_segment()` so it renders immediately even if publishing has
        // paused (the cached init may be `None` or a stale frame).
        true
    }
}

impl Drop for LocalLidarStreamSource {
    fn drop(&mut self) {
        // Last subscriber gone → abort the pump task, which drops its watch
        // receiver. The pump held only a Weak<Self>, so this Drop is reached as
        // soon as the hub releases its Arc - no cycle keeps the source resident.
        if let Some(task) = self.pump_task.lock().take() {
            task.abort();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tentaflow_sdk_spec::{
        LidarFrameHeader, LIDAR_FRAME_VERSION, LIDAR_HEADER_LEN, LIDAR_LAYOUT_XYZ,
    };

    /// The UNCOMPRESSED body of a wire frame - inflates the LZ4 block when the pump
    /// chose to compress, so it always matches the originally published body.
    fn wire_body(frame: &[u8]) -> Vec<u8> {
        let h = LidarFrameHeader::decode_header(frame).expect("header");
        let body = &frame[LIDAR_HEADER_LEN..];
        if h.lz4_body() {
            lz4_flex::block::decompress(body, h.body_len().unwrap()).expect("inflate")
        } else {
            body.to_vec()
        }
    }

    #[test]
    fn prepare_wire_frame_compresses_repetitive_body_losslessly() {
        // A large, highly repetitive body must compress (flag set) and inflate back
        // bit-for-bit; the header must round-trip with host_send_us stamped.
        let pts: Vec<[f32; 3]> = (0..2000).map(|_| [1.0, 2.0, 3.0]).collect();
        let frame = build_frame(&pts, 9);
        let wire = prepare_wire_frame(&frame);
        let h = LidarFrameHeader::decode_header(&wire).expect("header");
        assert!(h.lz4_body(), "repetitive body must compress");
        assert!(wire.len() < frame.len(), "compressed frame is smaller");
        assert!(h.host_send_us > 0, "stamped");
        assert_eq!(
            wire_body(&wire),
            &frame[LIDAR_HEADER_LEN..],
            "lossless inflate"
        );
    }

    fn build_frame(points: &[[f32; 3]], seq: u32) -> Bytes {
        let header = LidarFrameHeader {
            version: LIDAR_FRAME_VERSION,
            layout: LIDAR_LAYOUT_XYZ,
            flags: 0,
            point_count: points.len() as u32,
            frame_seq: seq,
            timestamp_us: 1_000,
            host_send_us: 0,
            resolution: 0.05,
            origin: [0.0, 0.0, 0.0],
        };
        let mut buf = Vec::with_capacity(header.frame_len().unwrap());
        buf.extend_from_slice(&header.encode_header());
        for p in points {
            for c in p {
                buf.extend_from_slice(&c.to_le_bytes());
            }
        }
        Bytes::from(buf)
    }
}
