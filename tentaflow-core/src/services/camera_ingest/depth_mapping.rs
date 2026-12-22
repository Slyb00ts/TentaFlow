// =============================================================================
// File: services/camera_ingest/depth_mapping.rs - camera → metric depth → SLAM
// =============================================================================
//
// Per-camera depth-mapping loop. For a camera with depth mapping enabled (and a
// robot bound), it pulls the latest decoded RGB frame from the SAME stream
// TentaVision uses (Branch A frame mailbox, no extra capture), runs it through a
// metric depth model (in this process on a GPU build, otherwise a local `depth`
// service, POST /v1/depth), back-projects the metric depth map into a 3-D point
// cloud via pinhole intrinsics derived from the camera's horizontal FOV, transforms
// the cloud into the robot's SCENE frame using its pose at the capture time, and folds
// it into the shared SLAM map (`SlamSceneManager::on_lidar_frame`) - exactly the path a real LiDAR uses, so a
// phone's photos build the same map as a robot's LiDAR.
//
// Every frame that reaches a model is first recorded as the use of that camera by its
// owner, with the model version, and goes only to a target that may receive raw
// pictures. When either is impossible the frame is not sent.
//
// The loop is a strict best-effort: a missing pose, no running depth service, a
// refused or failed call only leaves its cameras out for a while - the camera session
// and dashboard are never affected.

#![cfg(feature = "camera")]

use std::collections::HashMap;
#[cfg(any(test, not(feature = "inference-vision-gpu")))]
use std::io::Cursor;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use anyhow::{anyhow, Result};
#[cfg(any(test, not(feature = "inference-vision-gpu")))]
use base64::{engine::general_purpose::STANDARD, Engine};
use dashmap::DashMap;
use tokio::task::JoinHandle;
use tracing::{debug, info, warn};

use tentaflow_sdk_spec::{
    LidarFrameHeader, LIDAR_FRAME_VERSION, LIDAR_HEADER_LEN, LIDAR_LAYOUT_XYZ,
};
use tentaflow_slam::Pose;

use super::evidence::{Capture, Frame};
use crate::addon::host_functions::camera::{latest_rgb_frame_global, RgbFrame};
use crate::db::repository::{self, DepthMappingConfig};
use crate::db::DbPool;
use crate::services::slam_scene::SlamSceneManager;

/// Voxel grid resolution (m) the depth cloud dedups into - matches the Go2 LiDAR
/// grid so a phone's map and a robot's map share one cell size.
const MAP_RESOLUTION_M: f32 = 0.05;

/// Drop depth samples beyond this range (m, AFTER scale). Monocular metric depth grows
/// unreliable with range (error ∝ distance) and over-spreads under a pinhole model, so
/// the far tail is the sprawling "garbage" - only the near structure is trustworthy.
/// 3 m keeps the reliable bulk (Go2 indoor p50 ≈ 2.2 m after scale) and cuts the tail.
const MAX_DEPTH_M: f32 = 3.0;

/// Pixel stride when sampling the depth map. A dense map (e.g. 504×378 ≈ 190k px)
/// is decimated to keep the per-frame cloud near a LiDAR's point budget; the
/// voxel grid dedups the rest anyway.
const PIXEL_STRIDE: usize = 3;

/// The operation as it stands in data policies and records, shared with `/v1/depth`.
const OPERATION: &str = "vision.depth";

/// How long a camera waits after a refused or failed call. A refusal lasts until somebody
/// changes the policy, the model or the service, and every try leaves a replicated record.
const RETRY_AFTER: Duration = Duration::from_secs(10);

/// The GPU launch is amortized over all frames of an owner. A service gets one frame per call,
/// so a failure stays with its own camera.
#[cfg(feature = "inference-vision-gpu")]
const FRAMES_PER_CALL: usize = usize::MAX;
#[cfg(not(feature = "inference-vision-gpu"))]
const FRAMES_PER_CALL: usize = 1;

/// Set of cameras with depth mapping ON - the work-list the SINGLE central worker
/// iterates each tick. One shared model + ONE GPU launch is amortized across ALL of
/// them, so adding a camera/robot does NOT spin up another inference loop.
fn active() -> &'static DashMap<String, ()> {
    static A: OnceLock<DashMap<String, ()>> = OnceLock::new();
    A.get_or_init(DashMap::new)
}

/// The single central batched worker handle. Started lazily by the first active
/// camera; self-exits when `active` empties; `ensure_depth_mapping` restarts it.
fn worker() -> &'static std::sync::Mutex<Option<JoinHandle<()>>> {
    static W: OnceLock<std::sync::Mutex<Option<JoinHandle<()>>>> = OnceLock::new();
    W.get_or_init(|| std::sync::Mutex::new(None))
}

/// Start the depth-mapping loop for a camera IF mapping is enabled for it (and a
/// robot is bound). Idempotent: a no-op when mapping is off or a loop is already
/// running. Called at camera hydrate and on pushed-camera registration.
pub fn ensure_depth_mapping(camera_id: &str) {
    let Some(pool) = crate::db::global_pool() else {
        return;
    };
    let cfg = match crate::db::repository::camera_depth_mapping_config(&pool, camera_id) {
        Ok(Some(c)) => c,
        Ok(None) => {
            active().remove(camera_id);
            return;
        }
        Err(e) => {
            warn!("[depth_mapping] config read failed for {camera_id}: {e}");
            return;
        }
    };
    // Pre-load + autotune the native depth model ONCE, off the loop (the first GPU
    // forward compiles kernels, ~20 s on wgpu). Doing it here - as soon as ANY camera
    // enables depth mapping, before frames/pose flow - means the loop's first real
    // frame is already fast instead of stalling on autotune.
    #[cfg(feature = "inference-vision-gpu")]
    {
        static PREWARM: std::sync::Once = std::sync::Once::new();
        PREWARM.call_once(|| {
            // Prewarm the model on the shared inference thread (not a one-off thread), so
            // its first forward runs on the same thread/cubecl state as real inference.
            tokio::spawn(async {
                match crate::vision::burn_backend::run_blocking(
                    crate::vision::depth_anything::prewarm,
                )
                .await
                {
                    Ok(Ok(())) => {}
                    Ok(Err(e)) => warn!("[depth_mapping] depth prewarm failed: {e}"),
                    Err(e) => warn!("[depth_mapping] depth prewarm thread dropped: {e}"),
                }
            });
        });
    }
    // Add this camera to the work-list and make sure the single central worker is
    // running. The worker batches ALL active cameras into one forward per tick.
    let newly = active().insert(camera_id.to_string(), ()).is_none();
    if newly {
        info!(
            "[depth_mapping] camera {} enabled (robot={} fov={:.0}) - {} active",
            cfg.camera_id,
            cfg.robot_id,
            cfg.fov_deg,
            active().len()
        );
    }
    let mut w = worker().lock().unwrap_or_else(|e| e.into_inner());
    if w.as_ref().map(|h| h.is_finished()).unwrap_or(true) {
        *w = Some(tokio::spawn(central_worker()));
    }
}

/// Disable depth mapping for one camera (removed / toggled off). The central worker
/// stays alive idling on an empty work-list; `drain` stops it at shutdown.
pub fn stop_depth_mapping(camera_id: &str) {
    active().remove(camera_id);
}

/// Stop all depth mapping (process shutdown). Mirrors `vision_analysis::drain`.
pub fn drain() {
    active().clear();
    if let Some(h) = worker().lock().unwrap_or_else(|e| e.into_inner()).take() {
        h.abort();
    }
}

/// One camera's per-tick inputs, gathered before the shared batched forward.
struct Job {
    cfg: DepthMappingConfig,
    pose: Pose,
    /// The addon and the organization the camera belongs to.
    owner: (String, String),
    frame: RgbFrame,
}

impl Job {
    fn selection(&self) -> Frame {
        Frame {
            camera: self.cfg.camera_id.clone(),
            captured_ms: self.frame.captured_ms,
            pts_ns: self.frame.pts_ns,
            width: self.frame.width,
            height: self.frame.height,
            data: self.frame.rgb.clone(),
        }
    }
}

/// Splits the frames into calls. One call has one actor and one organization, so frames of
/// two owners never share it.
fn batches(jobs: Vec<Job>, limit: usize) -> Vec<Vec<Job>> {
    let mut batches: Vec<Vec<Job>> = Vec::new();
    for job in jobs {
        match batches
            .iter_mut()
            .find(|batch| batch.len() < limit && batch[0].owner == job.owner)
        {
            Some(batch) => batch.push(job),
            None => batches.push(vec![job]),
        }
    }
    batches
}

/// Cameras that wait after a refused or failed call, each with the time of its next try.
#[derive(Default)]
struct Held(HashMap<String, Instant>);

impl Held {
    fn holds(&self, camera: &str) -> bool {
        self.0
            .get(camera)
            .is_some_and(|until| Instant::now() < *until)
    }

    /// Warns once per camera, until one of its calls succeeds.
    fn hold<'a>(&mut self, cameras: impl IntoIterator<Item = &'a str>, reason: &anyhow::Error) {
        let until = Instant::now() + RETRY_AFTER;
        for camera in cameras {
            if self.0.insert(camera.to_string(), until).is_none() {
                warn!("[depth_mapping] no depth for {camera}: {reason:#}");
            } else {
                debug!("[depth_mapping] still no depth for {camera}: {reason:#}");
            }
        }
    }
}

/// Central batched depth worker. Each tick it gathers the FRESHEST frame + pose from
/// EVERY active depth-mapped camera, runs one batched forward per camera owner (GPU: a
/// single `[N,3,518,518]` launch amortized across the owner's sources; HTTP: per-camera
/// serial), and folds each resulting cloud into its robot's scene. Model-paced with
/// frame-skip (always the latest frame, intermediates dropped). Stays alive when no
/// camera is active.
async fn central_worker() {
    // Native depth is in-process + fast (~30 ms/batch) - let the MODEL pace the loop,
    // not an artificial fps cap; a tight tick + `Skip` keeps each pass on the freshest
    // frames. The HTTP path is heavier/remote, so pace it slower.
    #[cfg(feature = "inference-vision-gpu")]
    let interval = Duration::from_millis(33);
    #[cfg(not(feature = "inference-vision-gpu"))]
    let interval = Duration::from_millis(500);
    let mut tick = tokio::time::interval(interval);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut seq: u32 = 0;
    // Capture time of the last frame given to the model: the tick is faster than a camera, and
    // the same frame again adds nothing to the map but another record.
    let mut seen: HashMap<String, u64> = HashMap::new();
    let mut held = Held::default();

    loop {
        tick.tick().await;

        // A camera switched off and on again starts afresh, without waiting out a refusal.
        seen.retain(|camera, _| active().contains_key(camera));
        held.0.retain(|camera, _| active().contains_key(camera));
        let cams: Vec<String> = active().iter().map(|e| e.key().clone()).collect();
        if cams.is_empty() {
            continue; // idle - stay alive so a re-enabled camera needs no restart race
        }
        let Some(db) = crate::db::global_pool() else {
            continue;
        };

        // Gather one job per camera that has a live config + pose + frame. Config is
        // re-read each tick so live edits (FOV/pitch/scale calibration, robot binding,
        // disable) take effect with no restart.
        let t_gather = Instant::now();
        let mut jobs: Vec<Job> = Vec::with_capacity(cams.len());
        for cam in &cams {
            if held.holds(cam) {
                continue;
            }
            let cfg = match repository::camera_depth_mapping_config(&db, cam) {
                Ok(Some(cfg)) => cfg,
                Ok(None) => {
                    active().remove(cam); // mapping turned off / camera gone
                    continue;
                }
                Err(e) => {
                    held.hold([cam.as_str()], &e);
                    continue;
                }
            };
            let owner = match repository::camera_recording_identity(&db, cam) {
                Ok(Some((addon, org, _))) => (addon, org),
                Ok(None) => continue, // removed since the config was read
                Err(e) => {
                    held.hold([cam.as_str()], &e);
                    continue;
                }
            };
            // Grab the freshest frame WITH its capture timestamp, then place it with the
            // pose from THAT time - not "latest". The camera (WebRTC decode) lags the
            // light pose telemetry, so using the latest pose smears the cloud by the
            // camera latency × angular velocity whenever the robot turns.
            let newer_than = seen.get(cam).copied().unwrap_or(0);
            let Some(frame) = latest_rgb_frame_global(cam, newer_than).await else {
                continue; // no new frame yet
            };
            // One broken frame would fail the whole batch of its owner.
            if frame.rgb.len() != frame.width as usize * frame.height as usize * 3 {
                held.hold([cam.as_str()], &anyhow!("the camera frame is incomplete"));
                continue;
            }
            let Some(pose) = SlamSceneManager::global()
                .scene_pose_at(&cfg.pose_robot_id, (frame.captured_ms as i64) * 1000)
            else {
                continue; // robot not localized yet
            };
            seen.insert(cam.clone(), frame.captured_ms);
            jobs.push(Job {
                cfg,
                pose,
                owner,
                frame,
            });
        }
        if jobs.is_empty() {
            continue;
        }
        let t_pull_ms = t_gather.elapsed().as_secs_f64() * 1000.0;

        let frames = jobs.len();
        let mut t_infer_ms = 0.0;
        let mut t_rest_ms = 0.0;
        let mut total_pts = 0usize;
        for batch in batches(jobs, FRAMES_PER_CALL) {
            let t_infer = Instant::now();
            #[cfg(feature = "inference-vision-gpu")]
            let depths = infer_in_process(db.clone(), &batch).await;
            #[cfg(not(feature = "inference-vision-gpu"))]
            let depths = ask_service(db.clone(), &batch[0])
                .await
                .map(|depth| vec![depth]);
            t_infer_ms += t_infer.elapsed().as_secs_f64() * 1000.0;
            let depths = match depths {
                Ok(depths) => depths,
                Err(e) => {
                    held.hold(batch.iter().map(|job| job.cfg.camera_id.as_str()), &e);
                    continue;
                }
            };

            // Per-camera back-project + fold into each robot's scene.
            let t_rest = Instant::now();
            for (job, depth) in batch.iter().zip(depths) {
                held.0.remove(&job.cfg.camera_id);
                if !depth.is_metric {
                    // A non-metric model can't build a metre-scaled map - drop this camera
                    // from the work-list instead of burning a batch slot on it every tick.
                    warn!(
                        "[depth_mapping] non-metric depth for {} - disabling its mapping (deploy a *-Metric-* model)",
                        job.cfg.camera_id
                    );
                    active().remove(&job.cfg.camera_id);
                    continue;
                }
                maybe_dump_calibration(&depth, job);
                let points = backproject_to_scene(
                    &depth,
                    job.cfg.fov_deg,
                    job.cfg.fov_v_deg,
                    job.cfg.pitch_deg,
                    job.cfg.scale,
                    job.cfg.offset_m,
                    &job.pose,
                );
                if points.is_empty() {
                    continue;
                }
                seq = seq.wrapping_add(1);
                let frame =
                    encode_lidar_frame(&points, MAP_RESOLUTION_M, seq, depth_timestamp_us());
                SlamSceneManager::global().on_lidar_frame(&job.cfg.robot_id, &frame);
                total_pts += points.len() / 3;
            }
            t_rest_ms += t_rest.elapsed().as_secs_f64() * 1000.0;
        }

        // Tick-level host latency breakdown. The browser logs net + decode + render
        // separately (`[lidar latency]`).
        info!(
            "[depth_pipeline] batch={frames} pull={pull:.1} infer={infer:.1} \
             backproject+fold={rest:.1} host_total={tot:.1}ms pts={pts}",
            pull = t_pull_ms,
            infer = t_infer_ms,
            rest = t_rest_ms,
            tot = t_pull_ms + t_infer_ms + t_rest_ms,
            pts = total_pts,
        );
    }
}

/// Decoded depth response: a metric (or not) depth map sized `width × height`.
struct DepthMap {
    width: u32,
    height: u32,
    is_metric: bool,
    /// Row-major depth values (metres when `is_metric`).
    depth: Vec<f32>,
}

/// Metric depth for a batch of camera frames of ONE owner, in input order: one
/// `[N,3,518,518]` Burn forward (zero IPC). The batch as a whole succeeds or fails.
#[cfg(feature = "inference-vision-gpu")]
async fn infer_in_process(db: DbPool, jobs: &[Job]) -> Result<Vec<DepthMap>> {
    use crate::vision::{burn_backend, depth_anything};

    let version = depth_anything::version().await?;
    let frames: Vec<Frame> = jobs.iter().map(Job::selection).collect();
    // Off the inference thread, which every vision model of the process shares.
    let access = tokio::task::spawn_blocking(move || {
        Capture::in_db(db, &frames)?.begin(OPERATION, depth_anything::MODEL, &version)
    })
    .await??;
    let inputs: Vec<(std::sync::Arc<[u8]>, u32, u32)> = jobs
        .iter()
        .map(|job| (job.frame.rgb.clone(), job.frame.width, job.frame.height))
        .collect();
    // Runs on a large-stack thread - the burn-generated forward overruns the default
    // blocking-thread stack in debug builds. See `burn_backend::run_blocking`.
    let result = burn_backend::run_blocking(move || {
        let refs: Vec<(&[u8], u32, u32)> = inputs
            .iter()
            .map(|(rgb, w, h)| (rgb.as_ref(), *w, *h))
            .collect();
        depth_anything::infer_global_batch(&refs)
    })
    .await
    .unwrap_or_else(|_| Err(anyhow!("the depth inference did not finish")));
    access.complete(result.is_ok())?;
    Ok(result?
        .into_iter()
        .map(|(depth, width, height)| DepthMap {
            width,
            height,
            is_metric: true,
            depth,
        })
        .collect())
}

/// Metric depth of one frame from the local `depth` service, for a build without the GPU
/// vision stack.
#[cfg(any(test, not(feature = "inference-vision-gpu")))]
async fn ask_service(db: DbPool, job: &Job) -> Result<DepthMap> {
    let frame = job.selection();
    let (access, endpoint, jpeg) = tokio::task::spawn_blocking(move || {
        let (service, endpoint, model) = depth_service(&db)?;
        let jpeg = encode_jpeg(&frame.data, frame.width, frame.height)
            .ok_or_else(|| anyhow!("the camera frame cannot be encoded"))?;
        let access =
            Capture::in_db(db, &[frame])?.begin_service(OPERATION, (service, &endpoint), &model)?;
        anyhow::Ok((access, endpoint, jpeg))
    })
    .await??;
    let result = match depth_client() {
        Ok(client) => request_depth(client, &endpoint, &jpeg)
            .await
            .map_err(anyhow::Error::msg),
        Err(e) => Err(e),
    };
    access.complete(result.is_ok())?;
    result
}

/// The picture goes to the address that was checked and nowhere else: a proxy or a redirect
/// would carry it on.
#[cfg(any(test, not(feature = "inference-vision-gpu")))]
fn depth_client() -> Result<&'static reqwest::Client> {
    static CLIENT: OnceLock<reqwest::Client> = OnceLock::new();
    if let Some(client) = CLIENT.get() {
        return Ok(client);
    }
    let client = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(30))
        .build()?;
    Ok(CLIENT.get_or_init(|| client))
}

/// The `depth` service to ask, as its id, address and model. One that this node runs goes
/// before an external one, which may not receive raw pictures, and a running one before a
/// degraded one.
#[cfg(any(test, not(feature = "inference-vision-gpu")))]
fn depth_service(db: &DbPool) -> Result<(i64, String, String)> {
    use crate::services_repo::models;
    use crate::services_repo::services::{self, DeployMethod, ServiceStatus};
    let conn = db.read().map_err(|_| anyhow!("database unavailable"))?;
    let (service, endpoint) = services::list_all(&conn)?
        .into_iter()
        .filter(|s| {
            s.engine_id == "depth"
                && !s.paused
                && matches!(s.status, ServiceStatus::Running | ServiceStatus::Degraded)
        })
        .filter_map(|s| s.endpoint_url.clone().map(|endpoint| (s, endpoint)))
        .min_by_key(|(s, _)| {
            (
                s.deploy_method == DeployMethod::External,
                s.status != ServiceStatus::Running,
            )
        })
        .ok_or_else(|| anyhow!("no depth service is running"))?;
    let model = models::list_for_service(&conn, service.id)?
        .into_iter()
        .next()
        .ok_or_else(|| anyhow!("the depth service has no model"))?;
    Ok((service.id, endpoint, model.model_name))
}

/// Encode an RGB24 buffer as JPEG (small payload, lossless detail is irrelevant
/// for depth). `None` on a size mismatch or encoder error.
#[cfg(any(test, not(feature = "inference-vision-gpu")))]
fn encode_jpeg(rgb: &[u8], w: u32, h: u32) -> Option<Vec<u8>> {
    if w == 0 || h == 0 || rgb.len() != (w as usize) * (h as usize) * 3 {
        return None;
    }
    let buf = image::RgbImage::from_raw(w, h, rgb.to_vec())?;
    let mut out = Vec::new();
    image::DynamicImage::ImageRgb8(buf)
        .write_to(&mut Cursor::new(&mut out), image::ImageFormat::Jpeg)
        .ok()?;
    Some(out)
}

/// POST a JPEG to the depth service `/v1/depth` and parse the f32 depth map.
#[cfg(any(test, not(feature = "inference-vision-gpu")))]
async fn request_depth(
    client: &reqwest::Client,
    endpoint: &str,
    jpeg: &[u8],
) -> Result<DepthMap, String> {
    let url = format!("{}/v1/depth", endpoint.trim_end_matches('/'));
    let data_url = format!("data:image/jpeg;base64,{}", STANDARD.encode(jpeg));
    let body = serde_json::json!({
        "input": [{ "type": "image_url", "url": data_url }],
    });
    let resp = client
        .post(&url)
        .json(&body)
        .send()
        .await
        .map_err(|e| e.to_string())?;
    if !resp.status().is_success() {
        return Err(format!("status {}", resp.status()));
    }
    let v: serde_json::Value = resp.json().await.map_err(|e| e.to_string())?;
    let item = v
        .get("data")
        .and_then(|d| d.get(0))
        .ok_or_else(|| "missing data[0]".to_string())?;
    let width = item
        .get("width")
        .and_then(|x| x.as_u64())
        .ok_or("no width")? as u32;
    let height = item
        .get("height")
        .and_then(|x| x.as_u64())
        .ok_or("no height")? as u32;
    let is_metric = item
        .get("is_metric")
        .and_then(|x| x.as_bool())
        .unwrap_or(false);
    let b64 = item
        .get("depth_base64")
        .and_then(|x| x.as_str())
        .ok_or("no depth_base64")?;
    let raw = STANDARD.decode(b64).map_err(|e| e.to_string())?;
    if raw.len() != (width as usize) * (height as usize) * 4 {
        return Err("depth byte length mismatch".to_string());
    }
    let depth: Vec<f32> = raw
        .chunks_exact(4)
        .map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]]))
        .collect();
    Ok(DepthMap {
        width,
        height,
        is_metric,
        depth,
    })
}

/// One-shot calibration capture (`[vision] calib_dump = true`): writes the raw metric
/// depth map + camera pose + current (fov,pitch,scale) and the real robot's accumulated
/// lidar cloud (ground truth) to `/tmp/tf_calib/{depth,lidar}.bin`. Lets the offline
/// `depth_calib` example optimize the extrinsics against lidar without the robot live.
fn maybe_dump_calibration(depth: &DepthMap, job: &Job) {
    use std::sync::atomic::{AtomicBool, Ordering};
    static DONE: AtomicBool = AtomicBool::new(false);
    if !crate::vision::settings::get().calib_dump {
        return;
    }
    let lidar = match SlamSceneManager::global().snapshot(&job.cfg.pose_robot_id) {
        Some(s) if s.points.len() >= 300 => s.points, // need a real lidar cloud to fit against
        _ => return,
    };
    if DONE.swap(true, Ordering::SeqCst) {
        return;
    }
    let dir = std::path::Path::new("/tmp/tf_calib");
    if std::fs::create_dir_all(dir).is_err() {
        return;
    }
    let t = job.pose.translation();
    let q = job.pose.quat_xyzw();
    let mut d = Vec::with_capacity(64 + depth.depth.len() * 4);
    d.extend_from_slice(&0x4445_5054u32.to_le_bytes()); // "DEPT"
    d.extend_from_slice(&depth.width.to_le_bytes());
    d.extend_from_slice(&depth.height.to_le_bytes());
    for v in [job.cfg.fov_deg, job.cfg.pitch_deg, job.cfg.scale] {
        d.extend_from_slice(&v.to_le_bytes());
    }
    for v in job.cfg.offset_m {
        d.extend_from_slice(&v.to_le_bytes());
    }
    for v in t {
        d.extend_from_slice(&v.to_le_bytes());
    }
    for v in q {
        d.extend_from_slice(&v.to_le_bytes());
    }
    for v in &depth.depth {
        d.extend_from_slice(&v.to_le_bytes());
    }
    let mut l = Vec::with_capacity(8 + lidar.len() * 4);
    l.extend_from_slice(&0x4C49_4441u32.to_le_bytes()); // "LIDA"
    l.extend_from_slice(&((lidar.len() / 3) as u32).to_le_bytes());
    for v in &lidar {
        l.extend_from_slice(&v.to_le_bytes());
    }
    let _ = std::fs::write(dir.join("depth.bin"), &d);
    let _ = std::fs::write(dir.join("lidar.bin"), &l);
    info!(
        "[depth_calib] dumped capture: depth {}x{}, lidar {} pts, pose t={:?} -> /tmp/tf_calib",
        depth.width,
        depth.height,
        lidar.len() / 3,
        t
    );
}

/// Back-project a metric depth map into the robot's SCENE frame.
///
/// Intrinsics come from the horizontal FOV (no per-camera calibration table yet):
/// `fx = (w/2) / tan(fov/2)`, `fy = fx` (square pixels), principal point at centre.
/// Optical convention is `+x right, +y down, +z forward`; it maps to the pose's
/// body frame (FLU, Z-up) as `body = (z, -x, -y)`. Extrinsic calibration: `scale`
/// corrects the monocular metric scale; `pitch_deg` rotates the camera frame about
/// the body LEFT axis (a down-angled mount like the Go2's needs negative pitch) so
/// the cloud lands on the lidar instead of floating off. `offset_m` moves the ray
/// origin from the body origin to the camera's optical centre (body frame), since
/// the pose describes the body, not the lens. Then the scene transform.
fn backproject_to_scene(
    depth: &DepthMap,
    fov_deg: f32,
    fov_v_deg: f32,
    pitch_deg: f32,
    scale: f32,
    offset_m: [f32; 3],
    pose: &Pose,
) -> Vec<f32> {
    let w = depth.width as usize;
    let h = depth.height as usize;
    if w == 0 || h == 0 || depth.depth.len() != w * h {
        return Vec::new();
    }
    let cx = depth.width as f32 / 2.0;
    let cy = depth.height as f32 / 2.0;
    let fx = (depth.width as f32 / 2.0) / (fov_deg.to_radians() / 2.0).tan();
    // Vertical FOV is decoupled when set (>0): the depth model runs on a square frame
    // STRETCHED from the camera's wide 16:9 stream, so the true vertical FOV is far
    // narrower than the horizontal. `0` ⇒ square pixels (legacy `fy = fx`).
    let fy = if fov_v_deg > 0.0 {
        (depth.height as f32 / 2.0) / (fov_v_deg.to_radians() / 2.0).tan()
    } else {
        fx
    };
    // Mount-pitch rotation about the body LEFT (+Y) axis. Sign convention: NEGATIVE
    // pitch tilts the forward +X ray DOWN (toward -Z) - the Go2 camera case - and
    // positive tilts up. (Angle negated so the forward ray's bz = bx*sin(pitch).)
    let (sp, cp) = (-pitch_deg).to_radians().sin_cos();

    let mut out: Vec<f32> = Vec::with_capacity((w / PIXEL_STRIDE) * (h / PIXEL_STRIDE) * 3);
    let mut v = 0usize;
    while v < h {
        let row = v * w;
        let mut u = 0usize;
        while u < w {
            let d = depth.depth[row + u] * scale;
            if d.is_finite() && d > 0.05 && d <= MAX_DEPTH_M {
                let x_opt = (u as f32 - cx) * d / fx;
                let y_opt = (v as f32 - cy) * d / fy;
                let z_opt = d;
                // optical → body (FLU, Z-up)
                let bx0 = z_opt;
                let by = -x_opt;
                let bz0 = -y_opt;
                // apply mount pitch about +Y (left)
                let bx = bx0 * cp + bz0 * sp + offset_m[0];
                let by = by + offset_m[1];
                let bz = -bx0 * sp + bz0 * cp + offset_m[2];
                let world = pose.transform_point([bx as f64, by as f64, bz as f64]);
                out.push(world[0] as f32);
                out.push(world[1] as f32);
                out.push(world[2] as f32);
            }
            u += PIXEL_STRIDE;
        }
        v += PIXEL_STRIDE;
    }
    out
}

/// Encode world points into a canonical v2 XYZ LiDAR frame the SLAM ingest expects.
fn encode_lidar_frame(points: &[f32], resolution: f32, seq: u32, timestamp_us: i64) -> Vec<u8> {
    let count = (points.len() / 3) as u32;
    let header = LidarFrameHeader {
        version: LIDAR_FRAME_VERSION,
        layout: LIDAR_LAYOUT_XYZ,
        flags: 0,
        point_count: count,
        frame_seq: seq,
        timestamp_us,
        host_send_us: 0,
        resolution,
        origin: [0.0, 0.0, 0.0],
    };
    let mut out = header.encode_header().to_vec();
    debug_assert_eq!(out.len(), LIDAR_HEADER_LEN);
    for p in points {
        out.extend_from_slice(&p.to_le_bytes());
    }
    out
}

/// Wall-clock microseconds for the frame timestamp. A clock read here is fine -
/// this is a frame stamp, not a deterministic-replay value.
fn depth_timestamp_us() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_micros() as i64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::services::org::DEFAULT_ORG_ID;
    use crate::services::transport::Transport;
    use crate::services_repo::models::{self, NewModel};
    use crate::services_repo::services::{self, DeployMethod, NewService, ServiceStatus};
    use rusqlite::params;
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    fn job(camera: &str, owner: &str) -> Job {
        Job {
            cfg: DepthMappingConfig {
                camera_id: camera.into(),
                robot_id: "robot".into(),
                pose_robot_id: "robot".into(),
                fov_deg: 90.0,
                fov_v_deg: 0.0,
                fps: 5,
                pitch_deg: 0.0,
                scale: 1.0,
                offset_m: [0.0; 3],
            },
            pose: Pose::identity(),
            owner: (owner.into(), DEFAULT_ORG_ID.into()),
            frame: RgbFrame {
                rgb: vec![7; 8 * 8 * 3].into(),
                width: 8,
                height: 8,
                captured_ms: 1_700_000_000_000,
                pts_ns: Some(40_000_000),
            },
        }
    }

    #[test]
    fn a_call_never_holds_frames_of_two_owners() {
        let jobs = || vec![job("a", "one"), job("b", "two"), job("c", "one")];
        let cameras = |limit| -> Vec<Vec<String>> {
            batches(jobs(), limit)
                .iter()
                .map(|batch| batch.iter().map(|job| job.cfg.camera_id.clone()).collect())
                .collect()
        };
        assert_eq!(cameras(usize::MAX), [vec!["a", "c"], vec!["b"]]);
        assert_eq!(cameras(1), [["a"], ["b"], ["c"]]);
    }

    /// Camera frames used to reach the service with no record and with no check of where it runs
    /// or what it loaded.
    #[tokio::test]
    async fn a_frame_reaches_the_service_only_as_a_recorded_call_to_a_known_local_model() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v1/depth"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "data": [{
                    "width": 2, "height": 1, "is_metric": true,
                    "depth_base64": STANDARD.encode([1.5_f32, 2.5].map(f32::to_le_bytes).concat()),
                }],
            })))
            .mount(&server)
            .await;

        let conn = rusqlite::Connection::open_in_memory().unwrap();
        conn.pragma_update(None, "foreign_keys", true).unwrap();
        crate::db::migrations::run(&conn).unwrap();
        let mut service = NewService::minimal(
            "depth",
            DeployMethod::NativePythonBundle,
            Transport::HttpDirect,
        );
        service.status = ServiceStatus::Running;
        service.endpoint_url = Some(server.uri());
        let service = services::insert(&conn, &service).unwrap();
        models::insert(
            &conn,
            &NewModel {
                service_id: service,
                model_name: "depth-model".into(),
                display_name: None,
                capabilities: "[]".into(),
                context_length: None,
                quantization: None,
                is_default: true,
            },
        )
        .unwrap();
        let db: DbPool = std::sync::Arc::new(crate::db::Db::from_connection(conn));
        repository::set_setting(&db, repository::LOCAL_NODE_ID_SETTING, "node-one").unwrap();
        repository::insert_camera(
            &db,
            "hall",
            "robot-addon",
            "Hala",
            "fake_file",
            "file:///hall.mp4",
            5,
            5,
            None,
            None,
            "C",
            "default",
            None,
            None,
            None,
            Some(DEFAULT_ORG_ID),
        )
        .unwrap();
        let requests = || async { server.received_requests().await.unwrap().len() };
        let attempts = || -> Vec<(String, String, String, String)> {
            let conn = db.read().unwrap();
            let mut statement = conn
                .prepare(
                    "SELECT a.status, a.model_id, a.model_version, j.actor_id
                     FROM ml_job_attempts a JOIN ml_jobs j USING (org_id, task_id)
                     WHERE a.org_id = ?1 AND j.operation = 'vision.depth' ORDER BY a.rowid",
                )
                .unwrap();
            let rows = statement
                .query_map(params![DEFAULT_ORG_ID], |r| {
                    Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
                })
                .unwrap();
            rows.map(Result::unwrap).collect()
        };
        let attempt = |status: &str, version: &str| {
            (
                status.to_string(),
                "depth-model".to_string(),
                version.to_string(),
                "robot-addon".to_string(),
            )
        };
        let job = job("hall", "robot-addon");

        // Nobody has said which version the service loaded.
        assert!(ask_service(db.clone(), &job).await.is_err());
        assert_eq!(requests().await, 0);
        assert_eq!(attempts(), [attempt("rejected", "unresolved")]);

        db.write()
            .unwrap()
            .execute(
                "INSERT INTO compliance_model_versions
                   (org_id, service_id, model_id, model_version, source, actor_id, updated_at)
                 VALUES (?1, ?2, 'depth-model', 'v1', 'provider', 'admin', '2026-01-01')",
                params![DEFAULT_ORG_ID, service.to_string()],
            )
            .unwrap();
        let depth = ask_service(db.clone(), &job).await.unwrap();
        assert_eq!(depth.depth, [1.5, 2.5]);
        assert_eq!(requests().await, 1);
        assert_eq!(attempts()[1], attempt("completed", "v1"));
        let (selection, camera): (String, String) = db
            .read()
            .unwrap()
            .query_row(
                "SELECT i.selection, d.native_id FROM ml_job_inputs i
                 JOIN ml_job_attempts a USING (org_id, task_id, attempt_id)
                 JOIN data_assets d ON d.org_id = i.org_id AND d.asset_id = i.asset_id
                 WHERE a.status = 'completed'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(camera, "hall");
        let selection: serde_json::Value = serde_json::from_str(&selection).unwrap();
        assert_eq!(selection["captured_ms"], job.frame.captured_ms);
        assert_eq!(
            selection["sha256"],
            crate::compliance::governance::digest(&job.frame.rgb)
        );

        // An external service may not get a raw picture, whatever its address looks like.
        db.write()
            .unwrap()
            .execute(
                "UPDATE services SET deploy_method = 'external' WHERE id = ?1",
                params![service],
            )
            .unwrap();
        assert!(ask_service(db.clone(), &job).await.is_err());
        assert_eq!(requests().await, 1);
        assert_eq!(attempts()[2], attempt("rejected", "v1"));
    }

    #[test]
    fn lidar_frame_roundtrips_header() {
        let pts = vec![1.0_f32, 2.0, 3.0, 4.0, 5.0, 6.0];
        let frame = encode_lidar_frame(&pts, MAP_RESOLUTION_M, 7, 1234);
        let hdr = LidarFrameHeader::decode_header(&frame).expect("header");
        assert_eq!(hdr.point_count, 2);
        assert_eq!(hdr.frame_seq, 7);
        assert_eq!(hdr.version, LIDAR_FRAME_VERSION);
        assert!((hdr.resolution - MAP_RESOLUTION_M).abs() < 1e-6);
    }
}
