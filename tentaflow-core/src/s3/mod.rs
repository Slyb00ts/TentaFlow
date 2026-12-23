// =============================================================================
// File: s3/mod.rs - "Magazyn danych", the S3 object storage native app
//       (SUM/lakehouse/PLAN-LH01-TENTAFLOW-S3.md section 5.1, wave S3-2).
//
//       An instance runs on the nodes that have per-node settings for it
//       (`addon_config` key `__s3_node/<node id>`: volume, listeners, region,
//       TLS, durability). On such a node, enabling the instance opens the
//       engine on the volume, starts the TLS listener (and the optional plain
//       HTTP one), the orphan sweeper, the access log writer and its WORM
//       archiver (`archive.rs`); disabling it stops them. Buckets and keys live in `tentaflow.db`
//       (`db/repository/s3.rs`). S3-5 adds the daily lifecycle, the
//       delivery of object events to TentaBus (`events.rs`), quotas
//       (`quota.rs`), space templates (`templates.rs`) and the write pause
//       for array snapshots (`quiesce`, plan §6.8). S3-6 adds the instance
//       keys (KEK, STS) with the background re-wrap after a KEK rotation and
//       the instance security settings (`security.rs`). S3-8 runs one
//       instance on several nodes: every node of the mesh with settings for
//       it is a host, each bucket has one home node, and the others pass its
//       requests on (`cluster.rs`). A host is turned on, off and checked from
//       the console (`setup.rs`). The files of the buckets kept here stand in
//       the organization's data catalogue (`governance.rs`), and an index of
//       them answers a search across buckets (`index/`).
// =============================================================================

pub mod access_log;
pub mod archive;
pub mod cluster;
pub mod console;
pub mod events;
pub(crate) mod governance;
pub mod index;
pub mod key_bundle;
pub mod keys;
pub mod native;
pub mod notices;
pub mod platform;
pub mod quota;
pub mod security;
pub mod setup;
pub mod templates;
pub mod volume_crypt;

use std::collections::HashMap;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock};
use std::time::Duration;

use anyhow::{anyhow, bail, Context, Result};
use parking_lot::Mutex;
use rustls::server::ResolvesServerCert;
use rustls::sign::{CertifiedKey, SingleCertAndKey};
use tentaflow_protocol::message_body::ErrorReason;
use tentaflow_protocol::s3::S3NodeSettings;
use tentaflow_s3::forward::S3Service;
use tentaflow_s3::server::{self, ServerOptions, TlsProvider};
use tentaflow_s3::store::volume::Durability;
use tentaflow_s3::store::{Engine, EngineConfig};

use crate::api::{tls_check, tls_store};
use crate::db::repository::{self, s3 as repo};
use crate::db::DbPool;

use setup::refusal;

pub use crate::db::repository::s3::S3_PACKAGE_ID as PACKAGE_ID;

/// Orphans (temporary files, data without metadata) older than this are
/// removed by the sweeper (plan §5.3).
const SWEEP_MIN_AGE: Duration = Duration::from_secs(24 * 3600);
const SWEEP_INTERVAL: Duration = Duration::from_secs(3600);

pub fn local_node_id() -> String {
    crate::sync::runtime::local_node_id().unwrap_or_else(|| "local".to_string())
}

fn settings_key(node_id: &str) -> String {
    format!("{}{node_id}", repo::S3_NODE_SETTINGS_PREFIX)
}

/// Defaults for a node that has no settings yet.
pub fn default_settings(volume_path: String) -> S3NodeSettings {
    S3NodeSettings {
        volume_path,
        bind: "0.0.0.0:9000".into(),
        plain_bind: None,
        region: "us-east-1".into(),
        tls_cert_path: None,
        tls_key_path: None,
        public_url: None,
        durability: "strict".into(),
        access_log_retention_days: access_log::DEFAULT_RETENTION_DAYS,
        access_log_archive_days: archive::DEFAULT_ARCHIVE_DAYS,
        enabled: true,
        index_db: None,
    }
}

pub fn validate_settings(s: &S3NodeSettings) -> Result<()> {
    let bad_path = |text: &str| refusal("folder_path", [], text);
    let bad_value = |field: &str, text: &str| refusal("invalid", [("field", field.into())], text);
    let address = |field: &str, a: &str| {
        a.parse::<SocketAddr>().map_err(|_| {
            let params = [("address", a.to_string())];
            refusal("address_wrong", params, format!("{field} must be ip:port"))
        })
    };
    if s.volume_path.is_empty() || !Path::new(&s.volume_path).is_absolute() {
        return Err(bad_path("volume_path must be an absolute path"));
    }
    // The system resolves a symbolic link before the `..` after it, so
    // `/srv/link/../volume` is not `/srv/volume`: no check by name would see
    // where the volume really goes (review S3-6-4 B5).
    if Path::new(&s.volume_path)
        .components()
        .any(|c| matches!(c, std::path::Component::ParentDir))
    {
        return Err(bad_path("volume_path must not contain '..'"));
    }
    let bind = address("bind", &s.bind)?;
    if let Some(p) = &s.plain_bind {
        let plain = address("plain_bind", p)?;
        if p == &s.bind || plain.port() == bind.port() {
            return Err(refusal(
                "port_taken",
                [("port", plain.port().to_string())],
                "plain_bind must use another port than bind",
            ));
        }
    }
    if s.region.is_empty()
        || s.region.len() > 32
        || !s
            .region
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-')
    {
        return Err(bad_value(
            "region",
            "region must be 1-32 characters [A-Za-z0-9-]",
        ));
    }
    if !matches!(s.durability.as_str(), "strict" | "relaxed") {
        return Err(bad_value(
            "durability",
            "durability must be strict or relaxed",
        ));
    }
    let empty = |p: &Option<String>| p.as_deref().is_none_or(str::is_empty);
    if empty(&s.tls_cert_path) != empty(&s.tls_key_path) {
        return Err(refusal(
            "certificate_pair",
            [],
            "tls_cert_path and tls_key_path go together",
        ));
    }
    if let Some(u) = s.public_url.as_deref().filter(|u| !u.is_empty()) {
        let plain = url::Url::parse(u).is_ok_and(|u| {
            u.scheme() == "https"
                && u.host_str().is_some()
                && u.path() == "/"
                && u.query().is_none()
                && u.fragment().is_none()
                && u.username().is_empty()
                && u.password().is_none()
        });
        if !plain {
            return Err(refusal(
                "public_address",
                [],
                "public_url must be https://name or https://name:port",
            ));
        }
    }
    if !(1..=3650).contains(&s.access_log_retention_days) {
        return Err(bad_value(
            "access_log_retention_days",
            "access_log_retention_days must be 1-3650",
        ));
    }
    if !(1..=36500).contains(&s.access_log_archive_days) {
        return Err(bad_value(
            "access_log_archive_days",
            "access_log_archive_days must be 1-36500",
        ));
    }
    Ok(())
}

/// `p` as the system resolves it: the real path of its longest existing
/// ancestor (every symbolic link in it followed, `..` after a link taken
/// from the link's target), with the missing rest appended. Refused when a
/// component is there but does not resolve (a dangling link, no
/// permission, not a directory): where the path leads is then not known.
fn resolve(p: &Path) -> Result<PathBuf> {
    use std::io::ErrorKind;
    let mut existing = p.to_path_buf();
    let mut rest: Vec<std::ffi::OsString> = Vec::new();
    loop {
        match std::fs::canonicalize(&existing) {
            Ok(mut out) => {
                for part in rest.iter().rev() {
                    if part == ".." {
                        out.pop();
                    } else {
                        out.push(part);
                    }
                }
                return Ok(out);
            }
            // Also the answer for a dangling link: only a name that is not
            // there at all is a missing tail.
            Err(e) if e.kind() == ErrorKind::NotFound => match std::fs::symlink_metadata(&existing)
            {
                Err(e) if e.kind() == ErrorKind::NotFound => {}
                Err(e) => bail!("{} cannot be checked: {e}", existing.display()),
                Ok(_) => bail!(
                    "{} is there but does not resolve (a dangling symbolic link)",
                    existing.display()
                ),
            },
            Err(e) => bail!("{} cannot be resolved: {e}", existing.display()),
        }
        match (existing.file_name(), existing.parent()) {
            (Some(name), Some(parent)) => {
                rest.push(name.to_os_string());
                existing = parent.to_path_buf();
            }
            _ => bail!("{} cannot be resolved", p.display()),
        }
    }
}

/// [`resolve`] for a directory the platform or another instance uses: as
/// it is written when it does not resolve.
fn real_path(p: &Path) -> PathBuf {
    resolve(p).unwrap_or_else(|_| p.to_path_buf())
}

/// The directories the platform removes or moves on its own: TENTAFLOW_HOME,
/// every storage category (models, caches, the data directories every
/// organization has for each addon instance, which an uninstall removes,
/// ...), the instance's data directory and the addon package store, whose
/// version directories an update or a package removal replaces (on the
/// desktop it lies outside TENTAFLOW_HOME).
fn removed_by_the_platform(instance_data_dir: &Path) -> Vec<(PathBuf, &'static str)> {
    let mut out = vec![
        (
            crate::paths::tentaflow_home().to_path_buf(),
            "TENTAFLOW_HOME",
        ),
        (crate::paths::cache_dir(), "the cache directory"),
        (
            instance_data_dir.to_path_buf(),
            "the instance data directory",
        ),
        (
            crate::addon::bundled::packages_root(),
            "the addon package store",
        ),
    ];
    for c in crate::paths::ALL_STORAGE_CATEGORIES {
        out.push((crate::paths::category_dir(c), c.setting_key()));
    }
    out
}

fn overlap(a: &Path, b: &Path) -> bool {
    a.starts_with(b) || b.starts_with(a)
}

/// Refuses a volume path equal to, inside or containing a directory the
/// platform removes or moves on its own (an uninstall removes the instance
/// data directory recursively; storage moves migrate category directories),
/// or another S3 instance's volume on this node (review S3-6-3 B5, audit
/// N22). Paths are compared as written and as the system resolves them
/// (review S3-6-4 B5), so neither a symbolic link nor a `..` after one
/// hides an overlap; a path that does not resolve is refused. Returns the
/// resolved path: the engine works there, not through the links.
pub fn check_volume_location(
    db: &DbPool,
    instance_id: &str,
    node_id: &str,
    instance_data_dir: &Path,
    volume_path: &str,
) -> Result<PathBuf> {
    let vol = Path::new(volume_path);
    if vol
        .components()
        .any(|c| matches!(c, std::path::Component::ParentDir))
    {
        return Err(refusal(
            "folder_path",
            [],
            "volume_path must not contain '..'",
        ));
    }
    let vol_real = resolve(vol).map_err(|e| match std::fs::metadata(vol) {
        Err(io) if io.kind() == std::io::ErrorKind::PermissionDenied => setup::no_access(vol, &io),
        Err(io) if io.kind() == std::io::ErrorKind::NotADirectory => setup::not_a_folder(vol),
        _ => refusal(
            "folder_unreadable",
            [("folder", volume_path.to_string())],
            format!("volume_path {volume_path}: {e:#}"),
        ),
    })?;
    let clash = |other: &Path| overlap(vol, other) || overlap(&vol_real, &real_path(other));
    for (dir, what) in removed_by_the_platform(instance_data_dir) {
        if clash(&dir) {
            return Err(refusal(
                "folder_reserved",
                [("folder", dir.display().to_string())],
                format!(
                    "volume_path {volume_path} overlaps {what} ({}), which the platform removes \
                     or moves on its own; put the volume on its own path",
                    dir.display()
                ),
            ));
        }
    }
    for (other, other_path) in configured_volumes(db, node_id)? {
        if other == instance_id {
            continue;
        }
        if clash(Path::new(&other_path)) {
            return Err(refusal(
                "folder_in_use",
                [("folder", other_path.clone())],
                format!(
                    "volume_path {volume_path} overlaps the volume of instance {other} \
                     ({other_path}) on this node"
                ),
            ));
        }
    }
    Ok(vol_real)
}

/// The volume path of every installed instance with settings for `node_id`.
fn configured_volumes(db: &DbPool, node_id: &str) -> Result<Vec<(String, String)>> {
    let mut out = Vec::new();
    for instance in repo::s3_installed_instances(db)? {
        if let Some(s) = node_settings(db, &instance, node_id)? {
            out.push((instance, s.volume_path));
        }
    }
    Ok(out)
}

/// The other direction of [`check_volume_location`] (review S3-6-4 B5): a
/// storage category moving from `old` to `new` must neither carry nor cover
/// nor land inside an S3 volume of this node, the one its settings name or
/// any volume tree (`.tfs3`) at, above or below `new`, whatever the
/// settings say: a later move would take the volume along and remove its
/// source, and the category's own clean-ups would reach it.
pub fn check_category_move(db: &DbPool, old: &Path, new: &Path) -> Result<()> {
    let node = local_node_id();
    let (old_real, new_real) = (real_path(old), real_path(new));
    for (instance, volume) in configured_volumes(db, &node)? {
        let v = Path::new(&volume);
        let v_real = real_path(v);
        for (dir, dir_real) in [(old, &old_real), (new, &new_real)] {
            if overlap(v, dir) || overlap(&v_real, dir_real) {
                bail!(
                    "{} overlaps the volume of S3 instance {instance} ({volume}); \
                     move the volume first",
                    dir.display()
                );
            }
        }
    }
    if let Some(found) = volume_tree_around(&new_real)? {
        bail!(
            "{} holds or lies in an S3 volume ({}); choose another path",
            new.display(),
            found.display()
        );
    }
    Ok(())
}

/// Most directories [`volume_tree_around`] walks below a path before it
/// gives up and refuses: a category does not move into a large tree.
const VOLUME_SEARCH_MAX_DIRS: usize = 100_000;

/// An S3 volume (a directory holding `.tfs3`) at `p`, in one of its
/// ancestors or anywhere below it; links are not followed.
fn volume_tree_around(p: &Path) -> Result<Option<PathBuf>> {
    let is_volume = |d: &Path| std::fs::symlink_metadata(d.join(".tfs3")).is_ok();
    if let Some(found) = p.ancestors().find(|a| is_volume(a)) {
        return Ok(Some(found.to_path_buf()));
    }
    let mut stack = vec![p.to_path_buf()];
    let mut seen = 0usize;
    while let Some(dir) = stack.pop() {
        let entries = match std::fs::read_dir(&dir) {
            Ok(rd) => rd,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => bail!("{} cannot be searched for an S3 volume: {e}", dir.display()),
        };
        for e in entries {
            let e = e?;
            if !e.file_type()?.is_dir() {
                continue;
            }
            let path = e.path();
            if is_volume(&path) {
                return Ok(Some(path));
            }
            seen += 1;
            if seen > VOLUME_SEARCH_MAX_DIRS {
                bail!(
                    "{} holds too many directories to be searched for an S3 volume",
                    p.display()
                );
            }
            stack.push(path);
        }
    }
    Ok(None)
}

/// The data directory of an instance on this node (where its access log
/// and token key live), without creating it.
pub fn instance_data_dir(instance_id: &str) -> Result<PathBuf> {
    crate::addon::fs_sandbox::addon_data_dir_no_create(
        crate::services::org::DEFAULT_ORG_ID,
        instance_id,
    )
    .map_err(|e| anyhow!("instance data dir: {e:?}"))
}

/// This instance's settings for `node_id`; `None` = the node does not host it.
pub fn node_settings(
    db: &DbPool,
    instance_id: &str,
    node_id: &str,
) -> Result<Option<S3NodeSettings>> {
    let key = settings_key(node_id);
    let rows = repository::list_addon_config_prefixed(db, instance_id, &key)?;
    let Some((_, value, _)) = rows
        .into_iter()
        .find(|(rest, _, _)| rest.is_empty() || rest == &key)
    else {
        return Ok(None);
    };
    Ok(Some(
        serde_json::from_str(&value).context("stored S3 node settings")?,
    ))
}

/// Stores settings (replicated with the instance) and audits the change.
/// This makes the node a host of the instance. Settings the store could not
/// start with here are refused before anything is stored ([`setup::check`]);
/// for a store that is turned off only what they say is looked at.
pub fn set_node_settings(
    db: &DbPool,
    instance_id: &str,
    node_id: &str,
    settings: &S3NodeSettings,
    actor_user_id: &str,
) -> Result<()> {
    let data_dir = instance_data_dir(instance_id)?;
    if settings.enabled {
        setup::check(db, instance_id, node_id, &data_dir, settings)?;
    } else {
        validate_settings(settings)?;
        check_volume_location(db, instance_id, node_id, &data_dir, &settings.volume_path)?;
    }
    repo::s3_node_settings_set(
        db,
        instance_id,
        node_id,
        serde_json::to_value(settings)?,
        "s3.instance.settings",
        actor_user_id,
    )
}

/// An instance serving on this node.
pub struct Running {
    pub settings: S3NodeSettings,
    pub engine: Arc<Engine>,
    /// Serves the requests other nodes pass on, as the listeners do theirs.
    pub(crate) service: S3Service,
    guests: cluster::Guests,
    /// Places for the uploads other nodes pass on to this instance.
    uploads: Arc<tokio::sync::Semaphore>,
    /// The share of them each owner has, over all their keys and links.
    upload_owners: Arc<tentaflow_s3::relay::KeyShares>,
    /// The part of it each link has.
    upload_links: Arc<tentaflow_s3::relay::KeyShares>,
    pub platform: Arc<platform::CorePlatform>,
    pub index: Arc<index::Index>,
    pub log: Arc<access_log::AccessLog>,
    pub endpoint: String,
    pub plain_endpoint: Option<String>,
    /// Of this instance alone; `None`: the certificate of the server.
    pub own_certificate: Option<Arc<CertifiedKey>>,
    pub events: Arc<events::Delivery>,
    /// Wakes the re-wrap of data keys under retired KEKs (`security.rs`).
    pub rewrap: Arc<tokio::sync::Notify>,
    /// Write pause for a snapshot: being set up (draining) or in force.
    pause: Mutex<Option<Pause>>,
    shutdown: tokio::sync::watch::Sender<bool>,
    tasks: Mutex<Vec<tokio::task::JoinHandle<()>>>,
    /// One message per listener task when it has returned (connections
    /// drained, port released).
    listeners_done: Mutex<std::sync::mpsc::Receiver<()>>,
    listeners: usize,
}

enum Pause {
    /// `quiesce` is draining the writes; a resume (or stop) meanwhile sets
    /// `cancelled`, and the pause then never takes effect.
    Pending { cancelled: bool },
    /// In force, with the task that resumes the writes at the deadline.
    Active(Paused),
}

struct Paused {
    _guard: tentaflow_s3::store::engine::QuiesceGuard,
    until_ms: i64,
    deadline: tokio::task::JoinHandle<()>,
}

impl Pause {
    /// Ends the pause: aborts the deadline of one in force, cancels one
    /// being set up.
    fn end(this: &mut Option<Pause>) -> Option<Paused> {
        match this.take() {
            Some(Pause::Active(p)) => {
                p.deadline.abort();
                Some(p)
            }
            Some(Pause::Pending { .. }) => {
                *this = Some(Pause::Pending { cancelled: true });
                None
            }
            None => None,
        }
    }
}

/// Clears a `Pending` pause left behind when `quiesce` fails or its caller
/// goes away while draining.
struct PendingPause<'a>(&'a Mutex<Option<Pause>>);

impl Drop for PendingPause<'_> {
    fn drop(&mut self) {
        let mut p = self.0.lock();
        if matches!(*p, Some(Pause::Pending { .. })) {
            *p = None;
        }
    }
}

/// Longest write pause (plan §6.8: writes wait at most 30 s each, so a
/// longer pause turns into client retries; ten minutes bounds a forgotten one).
pub const MAX_PAUSE_SECS: u32 = 600;

/// How long a pause waits for the writes in flight to finish.
const DRAIN_WAIT: Duration = Duration::from_secs(30);

fn audit_pause(db: &DbPool, instance_id: &str, actor: Option<&str>, action: &str, details: &str) {
    if let Err(e) = repository::log_audit(
        db,
        actor,
        Some(instance_id),
        action,
        Some(&format!("s3_instance:{instance_id}")),
        Some(details),
        None,
        Some(&local_node_id()),
    ) {
        tracing::warn!("s3 instance {instance_id}: audit {action}: {e:#}");
    }
}

/// Pauses the writes of the instance on this node for at most `hold_secs`
/// (audit `s3.quiesce`); returns when the volume is consistent on disk and
/// the snapshot may be taken. Resumed by [`resume`] or at the deadline.
pub async fn quiesce(db: &DbPool, instance_id: &str, hold_secs: u32, actor: &str) -> Result<i64> {
    if !(1..=MAX_PAUSE_SECS).contains(&hold_secs) {
        bail!("hold_secs must be 1-{MAX_PAUSE_SECS}");
    }
    let run = running(instance_id).ok_or_else(|| anyhow!("not running on this node"))?;
    {
        let mut p = run.pause.lock();
        if p.is_some() {
            bail!("writes are already paused");
        }
        *p = Some(Pause::Pending { cancelled: false });
    }
    let pending = PendingPause(&run.pause);
    let guard = run.engine.quiesce(DRAIN_WAIT).await?;
    let until_ms = chrono::Utc::now().timestamp_millis() + i64::from(hold_secs) * 1000;
    let deadline = {
        let (db, id) = (db.clone(), instance_id.to_string());
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_secs(u64::from(hold_secs))).await;
            if let Some(run) = running(&id) {
                let mut p = run.pause.lock();
                if matches!(*p, Some(Pause::Active(_))) {
                    // Dropping the guard resumes the writes.
                    drop(p.take());
                    drop(p);
                    tracing::warn!("s3 instance {id}: write pause ended at its deadline");
                    audit_pause(&db, &id, None, "s3.resume", "deadline");
                }
            }
        })
    };
    {
        let mut p = run.pause.lock();
        if !matches!(*p, Some(Pause::Pending { cancelled: false })) {
            deadline.abort();
            drop(guard);
            *p = None;
            bail!("resumed or stopped before the pause took effect");
        }
        *p = Some(Pause::Active(Paused {
            _guard: guard,
            until_ms,
            deadline,
        }));
    }
    drop(pending);
    audit_pause(
        db,
        instance_id,
        Some(actor),
        "s3.quiesce",
        &format!("hold_secs={hold_secs}"),
    );
    Ok(until_ms)
}

/// Resumes paused writes, or cancels a pause still draining; `false` =
/// they were not paused.
pub fn resume(db: &DbPool, instance_id: &str, actor: &str) -> Result<bool> {
    let run = running(instance_id).ok_or_else(|| anyhow!("not running on this node"))?;
    let ended = {
        let mut slot = run.pause.lock();
        let was = slot.is_some();
        (was, Pause::end(&mut slot))
    };
    let p = match ended {
        (false, _) => return Ok(false),
        (true, None) => {
            audit_pause(
                db,
                instance_id,
                Some(actor),
                "s3.resume",
                "cancelled while draining",
            );
            return Ok(true);
        }
        (true, Some(p)) => p,
    };
    let early_ms = p.until_ms - chrono::Utc::now().timestamp_millis();
    drop(p);
    audit_pause(
        db,
        instance_id,
        Some(actor),
        "s3.resume",
        &format!("before_deadline_ms={}", early_ms.max(0)),
    );
    Ok(true)
}

/// How long a stop waits for the listeners to drain their connections
/// (`ServerOptions::shutdown_grace` plus slack) before cutting them.
const STOP_WAIT: std::time::Duration = std::time::Duration::from_secs(12);
/// How long a stop waits after that for work that does not end with its
/// request (a bucket being removed, an upload being put together) to finish
/// or give up. Until it has, the volume is not given to another engine.
const WORK_WAIT: std::time::Duration = std::time::Duration::from_secs(60);

static RUNNING: LazyLock<Mutex<HashMap<String, Arc<Running>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));
/// Why an instance that should run here does not.
struct Fault {
    text: String,
    reason: ErrorReason,
}

static LAST_ERROR: LazyLock<Mutex<HashMap<String, Fault>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));
/// The engine of an instance that was stopped while work on its volume went
/// on: the volume is not free until that work ends.
static FINISHING: LazyLock<Mutex<HashMap<String, Arc<Engine>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));
/// Serializes starts and stops (the enable hook can run from a reconcile and
/// a dashboard toggle at once).
static LIFECYCLE: Mutex<()> = Mutex::new(());

pub fn running(instance_id: &str) -> Option<Arc<Running>> {
    RUNNING.lock().get(instance_id).cloned()
}

/// The running instance for a request of another node. Counted under the same
/// lock a stop takes the instance away with, so a stop waits for every one
/// it did not prevent (review S3-8-1 R-8).
pub fn guest(instance_id: &str) -> Option<cluster::Guest> {
    RUNNING.lock().get(instance_id).map(cluster::Guest::enter)
}

/// Whether the instance serves the volume at `root` here, now.
fn runs_in(instance_id: &str, root: &Path) -> bool {
    running(instance_id).is_some_and(|run| run.engine.volume().root() == root)
}

/// Whether work of the instance that was stopped here still holds the volume
/// at `root`.
fn finishing(instance_id: &str, root: &Path) -> bool {
    let mut finishing = FINISHING.lock();
    finishing.retain(|_, engine| !engine.wait_idle(Duration::ZERO));
    finishing
        .get(instance_id)
        .is_some_and(|engine| engine.volume().root() == root)
}

pub fn all_running() -> Vec<(String, Arc<Running>)> {
    RUNNING
        .lock()
        .iter()
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect()
}

pub fn last_error(instance_id: &str) -> Option<String> {
    LAST_ERROR.lock().get(instance_id).map(|f| f.text.clone())
}

/// [`last_error`] as a code the console words for a person.
pub fn last_problem(instance_id: &str) -> Option<ErrorReason> {
    LAST_ERROR.lock().get(instance_id).map(|f| f.reason.clone())
}

/// The 32-byte secret of this node's installation of the instance, kept in
/// the instance data dir and never shared: it seals the audit entries queued
/// in the bucket databases. (The file keeps the name it got when it also
/// sealed the listing tokens; those have an instance key now.)
fn node_secret(data_dir: &Path) -> Result<[u8; 32]> {
    let path = data_dir.join("token.key");
    if let Ok(bytes) = std::fs::read(&path) {
        if let Ok(key) = <[u8; 32]>::try_from(bytes.as_slice()) {
            return Ok(key);
        }
    }
    let mut key = [0u8; 32];
    getrandom::fill(&mut key).map_err(|e| anyhow!("random: {e}"))?;
    std::fs::create_dir_all(data_dir)?;
    let tmp = path.with_extension("tmp");
    {
        use std::io::Write;
        let mut opts = std::fs::OpenOptions::new();
        opts.write(true).create(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let mut f = opts.open(&tmp)?;
        f.write_all(&key)?;
        f.sync_all()?;
    }
    std::fs::rename(&tmp, &path)?;
    Ok(key)
}

/// The certificate files set for this instance alone, if any. Without them it
/// serves the certificate of the server, like every other https port.
fn own_certificate(settings: &S3NodeSettings) -> Result<Option<CertifiedKey>> {
    let (Some(cert), Some(key)) = (&settings.tls_cert_path, &settings.tls_key_path) else {
        return Ok(None);
    };
    if cert.is_empty() || key.is_empty() {
        return Ok(None);
    }
    let read = |path: &str| std::fs::read(path).with_context(|| format!("read {path}"));
    tls_check::pair(&read(cert)?, &read(key)?)
        .map(Some)
        .map_err(|problem| anyhow!("certificate {cert} with key {key}: {}", problem.code))
}

/// The public half of the listener's certificate.
pub struct Certificate {
    pub pem: String,
    pub sha256: String,
    pub not_after_ms: i64,
    pub self_signed: bool,
}

/// What the listener shows its clients now.
pub fn certificate(run: &Running) -> Result<Certificate> {
    use sha2::{Digest, Sha256};
    let chain = match &run.own_certificate {
        Some(own) => own.cert.clone(),
        None => tls_store::node().chain(),
    };
    let first = chain.first().ok_or_else(|| anyhow!("no certificate"))?;
    let (_, cert) =
        x509_parser::parse_x509_certificate(first).map_err(|e| anyhow!("the certificate: {e}"))?;
    Ok(Certificate {
        pem: tls_store::chain_pem(&chain),
        sha256: hex::encode(Sha256::digest(first)),
        not_after_ms: cert.validity().not_after.timestamp() * 1000,
        self_signed: cert.subject() == cert.issuer(),
    })
}

fn permission_checker(db: &DbPool) -> Arc<crate::addon::permissions::PermissionChecker> {
    // Tests run side by side: the checker of the process is of whichever of
    // them made an addon manager last, with a database of its own.
    let shared = (!cfg!(test))
        .then(crate::addon::permissions::global_permission_checker)
        .flatten();
    shared.unwrap_or_else(|| {
        let checker = Arc::new(crate::addon::permissions::PermissionChecker::new(
            db.clone(),
        ));
        checker.refresh_all();
        if tokio::runtime::Handle::try_current().is_ok() {
            checker.start_background_refresh();
        }
        checker
    })
}

/// A node became a host of the instance or stopped being one, or keys of the
/// instance arrived: this node starts, or stops when its own settings are
/// gone, and the keys go to the other hosts now, not on the next round. Off
/// the caller's thread: a start opens the volume, a stop drains the requests.
pub fn hosts_changed(db: &DbPool, instance_id: &str) {
    repo::bump_s3_generation();
    let Ok(handle) = tokio::runtime::Handle::try_current() else {
        return;
    };
    let (db, id) = (db.clone(), instance_id.to_string());
    tokio::task::spawn_blocking(move || {
        let enabled = repository::get_addon(&db, &id)
            .map(|a| a.is_some_and(|a| a.is_enabled))
            .unwrap_or(false);
        if !enabled {
            return;
        }
        let started = instance_data_dir(&id).and_then(|dir| start(&db, &id, &dir));
        if let Err(e) = started {
            tracing::error!("s3 instance {id}: after a change of its hosts: {e:#}");
        }
        if let Ok(mesh) = cluster::mesh() {
            handle.block_on(mesh.push_shared_secrets_to_trusted(None));
        }
    });
}

/// Why a new host does not start yet: the instance's keys come from its first
/// host and have not arrived. `None` = nothing to wait for. A node that keeps
/// buckets starts in any case, or a restart while the first host is down
/// would take them away.
fn waits_for_keys(db: &DbPool, instance_id: &str, node_id: &str) -> Result<Option<Fault>> {
    let first = repo::s3_first_host(db, instance_id)?;
    let Some(first) = first.filter(|first| first != node_id) else {
        return Ok(None);
    };
    let ready = !repo::s3_instance_key_list(db, Some(instance_id))?.is_empty()
        || setup::keeps_buckets(db, instance_id, node_id)?;
    Ok((!ready).then(|| Fault {
        text: format!(
            "this node waits for the instance's keys from node {first}, its first host, and \
             starts by itself once they arrive"
        ),
        reason: ErrorReason {
            code: "keys_pending".into(),
            params: [("node".to_string(), first)].into(),
        },
    }))
}

/// Starts the instance on this node, or restarts it when its settings
/// changed. `Ok(false)` = this node does not serve the instance: it has no
/// settings for it, an administrator turned it off here, or it waits for its
/// keys ([`last_error`] says so).
pub fn start(db: &DbPool, instance_id: &str, data_dir: &Path) -> Result<bool> {
    let _guard = LIFECYCLE.lock();
    let node_id = local_node_id();
    let settings = node_settings(db, instance_id, &node_id)?.filter(|s| s.enabled);
    let Some(settings) = settings else {
        stop_locked(instance_id);
        LAST_ERROR.lock().remove(instance_id);
        return Ok(false);
    };
    let written = repo::s3_publish_home_rows(db, instance_id, &node_id)?;
    if written > 0 {
        tracing::info!("s3 instance {instance_id}: {written} own ledger entries written again");
    }
    if let Some(cipher) = crate::addon::native_apps::global_settings_cipher() {
        security::ensure_first_keys(db, &cipher, instance_id)?;
    }
    if let Some(why) = waits_for_keys(db, instance_id, &node_id)? {
        stop_locked(instance_id);
        tracing::info!("s3 instance {instance_id}: not started: {}", why.text);
        LAST_ERROR.lock().insert(instance_id.to_string(), why);
        return Ok(false);
    }
    if running(instance_id).is_some_and(|r| r.settings == settings) {
        return Ok(true);
    }
    stop_locked(instance_id);
    match start_locked(db, instance_id, data_dir, &node_id, settings.clone()) {
        Ok(run) => {
            tracing::info!(
                "s3 instance {instance_id}: serving {} (plain: {})",
                run.endpoint,
                run.plain_endpoint.as_deref().unwrap_or("off")
            );
            RUNNING
                .lock()
                .insert(instance_id.to_string(), Arc::new(run));
            LAST_ERROR.lock().remove(instance_id);
            Ok(true)
        }
        Err(e) => {
            let text = format!("{e:#}");
            tracing::error!("s3 instance {instance_id}: not started: {text}");
            // The engine says what it met in words of its own; the check
            // names the same trouble with a code.
            let reason = setup::reason_of(&e).or_else(|| {
                let looked = setup::check(db, instance_id, &node_id, data_dir, &settings);
                setup::reason_of(&looked.err()?)
            });
            let reason = reason.unwrap_or_else(|| ErrorReason {
                code: "start_failed".into(),
                ..Default::default()
            });
            LAST_ERROR
                .lock()
                .insert(instance_id.to_string(), Fault { text, reason });
            Err(e)
        }
    }
}

fn start_locked(
    db: &DbPool,
    instance_id: &str,
    data_dir: &Path,
    node_id: &str,
    settings: S3NodeSettings,
) -> Result<Running> {
    validate_settings(&settings)?;
    // Settings stored before this check, or a path that changed meaning
    // since (a symbolic link, a moved category): refused at every start.
    // The engine works on the resolved directory, so a link changed later
    // moves neither its lock nor its files (review S3-6-4 B5).
    let root = check_volume_location(db, instance_id, node_id, data_dir, &settings.volume_path)?;
    let handle = tokio::runtime::Handle::try_current()
        .map_err(|_| anyhow!("no tokio runtime to run the listeners on"))?;
    let node_secret = node_secret(data_dir)?;
    let log_path = data_dir.join("access_log.db");
    let log = access_log::AccessLog::open(
        &log_path,
        node_id.to_string(),
        settings.access_log_retention_days,
    )?;
    let cipher = crate::addon::native_apps::global_settings_cipher();
    if cipher.is_none() {
        tracing::warn!("s3 instance {instance_id}: no settings cipher, every key is refused");
    }
    let index = index::Index::open(db, data_dir, node_id, settings.index_db.as_ref());
    let platform = platform::CorePlatform::new(
        db.clone(),
        instance_id.to_string(),
        node_id.to_string(),
        cipher,
        permission_checker(db),
        Arc::new(platform::project_membership),
        node_secret,
        Some(log.clone()),
    );
    let platform = Arc::new(platform.with_index(index.clone()));
    let mut cfg = EngineConfig::new(&root);
    cfg.durability = match settings.durability.as_str() {
        "relaxed" => Durability::Relaxed,
        _ => Durability::Strict,
    };
    cfg.region = settings.region.clone();
    cfg.ids = Some((instance_id.to_string(), node_id.to_string()));
    // Owner decision P14: an instance that keeps buckets on this node needs
    // its volume's identity file; without it the path is not the volume (not
    // mounted, not unlocked, changed) and nothing is written there.
    cfg.expect_initialized = setup::keeps_buckets(db, instance_id, node_id)?;
    let engine = Engine::open(cfg, platform.clone()).map_err(|e| match e {
        tentaflow_s3::Error::VolumeInUse(_) => setup::folder_held(instance_id, &root),
        e => anyhow!(e).context(format!("volume {}", settings.volume_path)),
    })?;
    let own_certificate = own_certificate(&settings)?.map(Arc::new);
    let shown: Arc<dyn ResolvesServerCert> = match &own_certificate {
        Some(own) => Arc::new(SingleCertAndKey::from(own.clone())),
        None => tls_store::node(),
    };
    let tls = server::tls_config_with(shown, TlsProvider::Ring)?;

    let bind = |addr: &str| -> Result<tokio::net::TcpListener> {
        let std = std::net::TcpListener::bind(addr).with_context(|| format!("bind {addr}"))?;
        std.set_nonblocking(true)?;
        let _enter = handle.enter();
        Ok(tokio::net::TcpListener::from_std(std)?)
    };
    let tls_listener = bind(&settings.bind)?;
    let plain_listener = settings.plain_bind.as_deref().map(bind).transpose()?;

    let (shutdown, rx) = tokio::sync::watch::channel(false);
    let (done_tx, listeners_done) = std::sync::mpsc::channel::<()>();
    let service = tentaflow_s3::service::s3_service(engine.clone());
    let mut tasks = Vec::new();
    let endpoint = format!("https://{}", settings.bind);
    {
        let (svc, p, rx) = (service.clone(), engine.clone(), rx.clone());
        let id = instance_id.to_string();
        let done = done_tx.clone();
        tasks.push(handle.spawn(async move {
            let opts = ServerOptions {
                tls: Some(tls),
                ..ServerOptions::default()
            };
            if let Err(e) = server::serve(tls_listener, svc, p, opts, rx).await {
                tracing::error!("s3 instance {id}: TLS listener stopped: {e}");
            }
            let _ = done.send(());
        }));
    }
    let plain_endpoint = settings.plain_bind.as_ref().map(|b| format!("http://{b}"));
    if let Some(listener) = plain_listener {
        let (svc, p, rx) = (service.clone(), engine.clone(), rx);
        let id = instance_id.to_string();
        let done = done_tx.clone();
        tasks.push(handle.spawn(async move {
            if let Err(e) = server::serve(listener, svc, p, ServerOptions::default(), rx).await {
                tracing::error!("s3 instance {id}: plain listener stopped: {e}");
            }
            let _ = done.send(());
        }));
    }
    let listeners = tasks.len();
    let events = Arc::new(events::Delivery::default());
    let rewrap = Arc::new(tokio::sync::Notify::new());
    {
        let _enter = handle.enter();
        tasks.push(engine.spawn_sweeper(SWEEP_INTERVAL, SWEEP_MIN_AGE));
        tasks.push(tokio::spawn(engine.clone().run_lifecycle()));
        tasks.push(tokio::spawn(engine.clone().run_recognition()));
        tasks.push(tokio::spawn(engine.clone().run_sums()));
        tasks.push(tokio::spawn(engine.clone().run_occupancy()));
        tasks.push(tokio::spawn(tentaflow_s3::carry::run(
            engine.clone(),
            service.clone(),
        )));
        tasks.push(index.spawn(engine.clone(), instance_id.to_string()));
        tasks.push(events::spawn(
            engine.clone(),
            instance_id.to_string(),
            events.clone(),
        ));
        tasks.push(archive::spawn(
            engine.clone(),
            db.clone(),
            instance_id.to_string(),
            node_id.to_string(),
            log_path,
            settings.access_log_archive_days,
        ));
        tasks.push(security::spawn_rewrap(
            engine.clone(),
            db.clone(),
            instance_id.to_string(),
            rewrap.clone(),
        ));
        tasks.push(spawn_settings_report(
            engine.clone(),
            instance_id.to_string(),
        ));
    }
    Ok(Running {
        settings,
        engine,
        service,
        guests: cluster::Guests::default(),
        uploads: Arc::new(tokio::sync::Semaphore::new(cluster::UPLOADS)),
        upload_owners: tentaflow_s3::relay::KeyShares::new(cluster::UPLOADS_PER_OWNER),
        upload_links: tentaflow_s3::relay::KeyShares::new(cluster::UPLOADS_PER_LINK),
        platform,
        index,
        log,
        endpoint,
        plain_endpoint,
        own_certificate,
        events,
        rewrap,
        pause: Mutex::new(None),
        shutdown,
        tasks: Mutex::new(tasks),
        listeners_done: Mutex::new(listeners_done),
        listeners,
    })
}

/// Names, once after the start, the buckets whose stored settings this
/// build does not read (a policy stored before a stricter parser, audit
/// S3-6-2 N16): their requests fail closed until an administrator replaces
/// the setting (`S3BucketPolicySet`). The node status lists them as well.
fn spawn_settings_report(engine: Arc<Engine>, instance_id: String) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        match engine.unreadable_settings().await {
            Ok(list) => {
                for (bucket, why) in list {
                    tracing::error!(
                        "s3 instance {instance_id}: bucket {bucket} has settings this build \
                         does not read ({why}); its requests are refused until the setting \
                         is replaced"
                    );
                }
            }
            Err(e) => tracing::warn!("s3 instance {instance_id}: settings check failed: {e}"),
        }
    })
}

/// Stops the instance on this node (no-op when it is not running).
pub fn stop(instance_id: &str) {
    let _guard = LIFECYCLE.lock();
    stop_locked(instance_id);
}

fn stop_locked(instance_id: &str) {
    let Some(run) = RUNNING.lock().remove(instance_id) else {
        return;
    };
    // Paused writes would hold the requests in flight past the drain.
    drop(Pause::end(&mut run.pause.lock()));
    // Listeners stop accepting, release their ports and let the requests in
    // flight finish; only then the engine and the log close, so no request
    // of a stopped instance runs on a closed log or a closed engine, and a
    // restart can bind the same port.
    let _ = run.shutdown.send(true);
    let deadline = std::time::Instant::now() + STOP_WAIT;
    {
        let done = run.listeners_done.lock();
        for _ in 0..run.listeners {
            let left = deadline.saturating_duration_since(std::time::Instant::now());
            if done.recv_timeout(left).is_err() {
                tracing::warn!("s3 instance {instance_id}: listeners did not drain in time");
                break;
            }
        }
    }
    if !run.guests.leave(deadline) {
        tracing::warn!("s3 instance {instance_id}: requests of other nodes were cut");
    }
    for t in run.tasks.lock().drain(..) {
        t.abort();
    }
    run.engine.close();
    if !run.engine.wait_idle(WORK_WAIT) {
        tracing::error!(
            "s3 instance {instance_id}: work on the volume still runs; the volume is free \
             once it ends"
        );
        FINISHING
            .lock()
            .insert(instance_id.to_string(), run.engine.clone());
    }
    run.log.close();
    tracing::info!("s3 instance {instance_id}: stopped");
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Owner decision P14 (audit S3-6-2 N5): an instance that keeps buckets
    /// on this node does not start on a path without its volume's identity
    /// file (the volume not mounted or not unlocked, a changed path):
    /// nothing is written to the path and the node status names the reason.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn an_instance_with_buckets_does_not_start_without_its_volume() {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        crate::db::migrations::run(&conn).unwrap();
        let db: DbPool = Arc::new(crate::db::Db::from_connection(conn));
        let dir = tempfile::tempdir().unwrap();
        let mount = dir.path().join("mnt");
        std::fs::create_dir(&mount).unwrap();
        let instance = "s3-0000cccc";
        let node = local_node_id();
        let settings = S3NodeSettings {
            volume_path: mount.display().to_string(),
            bind: "127.0.0.1:0".into(),
            plain_bind: None,
            region: "us-east-1".into(),
            tls_cert_path: None,
            tls_key_path: None,
            public_url: None,
            durability: "strict".into(),
            access_log_retention_days: 30,
            access_log_archive_days: 365,
            enabled: true,
            index_db: None,
        };
        repository::upsert_addon_config_value(
            &db,
            instance,
            &settings_key(&node),
            &serde_json::to_string(&settings).unwrap(),
            false,
            None,
        )
        .unwrap();
        let row = repo::DbS3Bucket {
            instance_id: instance.into(),
            bucket: "wyniki".into(),
            bucket_id: "0123456789abcdef0123456789abcdef".into(),
            org_id: crate::services::org::DEFAULT_ORG_ID.into(),
            owner_kind: "user".into(),
            owner_id: "u-1".into(),
            project_id: None,
            created_at: 1,
            versioning: "off".into(),
            object_lock_enabled: false,
            default_retention_json: None,
            lifecycle_json: None,
            policy_json: None,
            cors_json: None,
            sse_default: "sse-s3".into(),
            quota_bytes: None,
            quota_objects: None,
            tags_json: None,
            home_node: node.clone(),
            replica_node: None,
            generation: 1,
            updated_at: 1,
            compliance_archive: false,
            registered_at: 1,
        };
        repo::s3_bucket_insert(&db, &row, None, None).unwrap();

        let err = start(&db, instance, &dir.path().join("data")).unwrap_err();
        assert!(format!("{err:#}").contains("no identity file"), "{err:#}");
        let shown = last_error(instance).unwrap();
        assert!(shown.contains("not mounted or not unlocked"), "{shown}");
        assert_eq!(
            std::fs::read_dir(&mount).unwrap().count(),
            0,
            "nothing written to the path"
        );
        assert!(running(instance).is_none());
    }

    /// The volume of a store that was stopped here while its work went on is
    /// not another store's: a moment later it is free.
    #[cfg(unix)]
    #[tokio::test]
    async fn the_work_a_stopped_store_ends_is_not_another_store() {
        let dir = tempfile::tempdir().unwrap();
        let platform = tentaflow_s3::StaticPlatform::new([], None).unwrap();
        let engine = Engine::open(EngineConfig::new(dir.path()), Arc::new(platform)).unwrap();
        let work = engine.work().unwrap();
        engine.close();
        let instance = "s3-0000dddd";
        FINISHING.lock().insert(instance.into(), engine);
        let said = |root: &Path| {
            setup::reason_of(&setup::folder_held(instance, root))
                .unwrap()
                .code
        };
        assert_eq!(said(dir.path()), "busy");
        assert_eq!(said(Path::new("/mnt/elsewhere")), "folder_held");
        drop(work);
        assert_eq!(said(dir.path()), "folder_held");
        assert!(FINISHING.lock().get(instance).is_none());
        assert!(!tentaflow_s3::store::volume::in_use(dir.path()));
    }

    /// B2: an S3 port shows the certificate of the server, also one installed
    /// while the instance runs, and the console hands out that same one.
    #[test]
    fn an_s3_port_shows_the_certificate_of_the_server() {
        async fn shown(port: u16) -> Vec<u8> {
            let http = reqwest::Client::builder()
                .danger_accept_invalid_certs(true)
                .tls_info(true)
                .no_proxy()
                .build()
                .unwrap();
            let answer = http.get(format!("https://127.0.0.1:{port}/")).send().await;
            let answer = answer.unwrap();
            let tls = answer.extensions().get::<reqwest::tls::TlsInfo>().unwrap();
            tls.peer_certificate().unwrap().to_vec()
        }
        crate::addon::fs_sandbox::with_tmp_home(|| {
            let runtime = tokio::runtime::Runtime::new().unwrap();
            runtime.block_on(async {
                let conn = rusqlite::Connection::open_in_memory().unwrap();
                crate::db::migrations::run(&conn).unwrap();
                let db: DbPool = Arc::new(crate::db::Db::from_connection(conn));
                let dir = tempfile::tempdir().unwrap();
                let instance = "s3-0000dddd";
                let port = std::net::TcpListener::bind("127.0.0.1:0")
                    .and_then(|listener| listener.local_addr())
                    .unwrap()
                    .port();
                let settings = S3NodeSettings {
                    bind: format!("127.0.0.1:{port}"),
                    durability: "relaxed".into(),
                    ..default_settings(dir.path().join("volume").display().to_string())
                };
                repository::upsert_addon_config_value(
                    &db,
                    instance,
                    &settings_key(&local_node_id()),
                    &serde_json::to_string(&settings).unwrap(),
                    false,
                    None,
                )
                .unwrap();
                let data = dir.path().join("data");
                tokio::task::spawn_blocking(move || start(&db, instance, &data).unwrap())
                    .await
                    .unwrap();
                let run = running(instance).unwrap();
                let server = tls_store::node();
                assert_eq!(shown(port).await, server.chain()[0].as_ref());

                let names =
                    std::collections::BTreeSet::from([crate::api::tls_identity::San::parse(
                        "s3.szpital.example",
                    )
                    .unwrap()]);
                let (cert, key) =
                    crate::api::tls_identity::generate("s3.szpital.example", &names).unwrap();
                server.install(&cert, &key).unwrap();
                let now = shown(port).await;
                assert_eq!(now, server.chain()[0].as_ref());
                let given = certificate(&run).unwrap();
                let given = rustls_pemfile::certs(&mut given.pem.as_bytes())
                    .next()
                    .unwrap()
                    .unwrap();
                assert_eq!(given.as_ref(), now);
                drop(run);
                tokio::task::spawn_blocking(move || stop(instance))
                    .await
                    .unwrap();
            });
        });
    }

    /// Reviews S3-8-1 R-8 and S3-8-1-2 B5: a stop, also the one inside a
    /// change of the port, waits for the requests of other nodes and for the
    /// work on the volume that outlives its request, and takes none
    /// meanwhile; only then another engine gets the volume.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn a_stop_waits_for_guests_and_for_work_on_the_volume() {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        crate::db::migrations::run(&conn).unwrap();
        let db: DbPool = Arc::new(crate::db::Db::from_connection(conn));
        let dir = tempfile::tempdir().unwrap();
        tls_store::TlsStore::open(dir.path().into(), "localhost".into(), Vec::new());
        let instance = "s3-0000eeee";
        let started = |bind: &str| {
            let settings = S3NodeSettings {
                volume_path: dir.path().join("volume").display().to_string(),
                bind: bind.into(),
                plain_bind: None,
                region: "us-east-1".into(),
                tls_cert_path: Some(dir.path().join("cert.pem").display().to_string()),
                tls_key_path: Some(dir.path().join("key.pem").display().to_string()),
                public_url: None,
                durability: "relaxed".into(),
                access_log_retention_days: 30,
                access_log_archive_days: 365,
                enabled: true,
                index_db: None,
            };
            repository::upsert_addon_config_value(
                &db,
                instance,
                &settings_key(&local_node_id()),
                &serde_json::to_string(&settings).unwrap(),
                false,
                None,
            )
            .unwrap();
            let (db, data) = (db.clone(), dir.path().join("data"));
            tokio::task::spawn_blocking(move || start(&db, instance, &data).unwrap())
        };
        let moment = std::time::Duration::from_millis(400);
        assert!(started("127.0.0.1:0").await.unwrap());
        let first = running(instance).unwrap();

        // Both are under way when the port changes.
        let visiting = guest(instance).unwrap();
        let work = first.engine.work().unwrap();
        // Another port and not another address: macOS answers on 127.0.0.1 alone.
        let free = std::net::TcpListener::bind("127.0.0.1:0").and_then(|free| free.local_addr());
        let moved = started(&free.unwrap().to_string());
        tokio::time::sleep(moment).await;
        assert!(guest(instance).is_none() && !moved.is_finished());
        assert!(first.engine.work().is_ok(), "stopped under a guest");
        drop(visiting);
        tokio::time::sleep(moment).await;
        assert!(!moved.is_finished(), "another engine got the volume");
        assert!(first.engine.work().is_err());
        drop(work);
        assert!(moved.await.unwrap());
        let second = running(instance).unwrap();
        assert_ne!(first.endpoint, second.endpoint);
        tokio::task::spawn_blocking(move || stop(instance))
            .await
            .unwrap();
        assert!(second.engine.work().is_err() && guest(instance).is_none());
    }
}
