// =============================================================================
// File: s3/setup.rs - whether a node can keep the files of an instance with
//       given settings, and which settings to propose to an administrator.
//
//       "Magazyn danych" is turned on in the console: a node, a folder, and
//       one button. Everything that would keep the engine from starting there
//       is looked at before the settings are stored, without writing to the
//       disk, and is said with a code the console words for a person
//       (`Refusal`). The engine's own checks at the start stay as they are:
//       what is true now may change before a restart.
// =============================================================================

use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use tentaflow_protocol::message_body::ErrorReason;
use tentaflow_protocol::s3::S3NodeSettings;
use tentaflow_s3::server::{self, TlsProvider};
use tentaflow_s3::store::volume::{self, Space};

use crate::db::repository::s3 as repo;
use crate::db::DbPool;

/// The least room a new folder must have: a store that is full with its first
/// files helps nobody.
const MIN_FREE_BYTES: u64 = 1 << 30;

/// The port proposed first (the one S3 programs try) and how many after it.
const FIRST_PORT: u16 = 9000;
const PORTS: u16 = 100;

/// Why the store cannot work with some settings: a code with its values, for
/// a console that says it in the reader's language, and a text for the logs.
#[derive(Debug)]
pub struct Refusal {
    pub reason: ErrorReason,
    text: String,
}

impl std::fmt::Display for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.text)
    }
}

impl std::error::Error for Refusal {}

pub(super) fn refusal<const N: usize>(
    code: &str,
    params: [(&str, String); N],
    text: impl Into<String>,
) -> anyhow::Error {
    Refusal {
        reason: ErrorReason {
            code: code.to_string(),
            params: params
                .into_iter()
                .map(|(k, v)| (k.to_string(), v))
                .collect(),
        },
        text: text.into(),
    }
    .into()
}

/// The reason in `e`, when it has one.
pub fn reason_of(e: &anyhow::Error) -> Option<ErrorReason> {
    e.chain()
        .find_map(|c| c.downcast_ref::<Refusal>())
        .map(|r| r.reason.clone())
}

/// Everything the start of the store on this node needs of `s`, looked at
/// without changing anything.
pub fn check(
    db: &DbPool,
    instance_id: &str,
    node_id: &str,
    data_dir: &Path,
    s: &S3NodeSettings,
) -> Result<()> {
    super::validate_settings(s)?;
    let root = super::check_volume_location(db, instance_id, node_id, data_dir, &s.volume_path)?;
    check_folder(&root, instance_id, keeps_buckets(db, instance_id, node_id)?)?;
    check_ports(instance_id, s)?;
    check_certificate(s)?;
    super::index::check(db, instance_id, s.index_db.as_ref())
}

pub(super) fn keeps_buckets(db: &DbPool, instance_id: &str, node_id: &str) -> Result<bool> {
    Ok(repo::s3_bucket_list(db, instance_id)?
        .iter()
        .any(|b| b.home_node == node_id))
}

/// `p`, or the nearest directory above it that is there.
fn existing(p: &Path) -> &Path {
    p.ancestors().find(|a| a.exists()).unwrap_or(p)
}

/// The room on the disk a folder is on, or will be on once it is made.
pub fn space_of(folder: &Path) -> Option<Space> {
    #[cfg(unix)]
    let space = volume::space(existing(folder)).ok();
    #[cfg(not(unix))]
    let space = crate::services::storage_admin::disk_space(existing(folder))
        .map(|(total, free)| Space { free, total });
    space
}

fn check_folder(root: &Path, instance_id: &str, keeps_buckets: bool) -> Result<()> {
    let there = existing(root);
    let at = |p: &Path| p.display().to_string();
    if !there.is_dir() {
        return Err(not_a_folder(root));
    }
    if let Err(e) = may_write(there) {
        return Err(no_access(there, &e));
    }
    let held = volume::identity(root).map_err(|e| {
        refusal(
            "folder_unreadable",
            [("folder", at(root))],
            format!("the volume at {}: {e}", root.display()),
        )
    })?;
    match held {
        Some(f) if f.instance_id != instance_id => {
            return Err(refusal(
                "folder_other_store",
                [("folder", at(root))],
                format!(
                    "the volume at {} belongs to instance {}",
                    root.display(),
                    f.instance_id
                ),
            ))
        }
        _ if volume::in_use(root) && !super::runs_in(instance_id, root) => {
            return Err(folder_held(instance_id, root))
        }
        // The store's own files are there already: a full disk is no reason
        // to keep it from serving them.
        Some(_) => return Ok(()),
        None if keeps_buckets => {
            return Err(refusal(
                "folder_without_store",
                [("folder", at(root))],
                format!(
                    "{} has no identity file although the instance keeps buckets on this node: \
                     the disk is not mounted or not unlocked, or it is another folder",
                    root.display()
                ),
            ))
        }
        None => {}
    }
    match space_of(there) {
        Some(space) if space.free < MIN_FREE_BYTES => Err(refusal(
            "folder_full",
            [
                ("folder", at(root)),
                ("size", space.free.to_string()),
                ("need", MIN_FREE_BYTES.to_string()),
            ],
            format!(
                "{} has {} bytes free, {MIN_FREE_BYTES} are needed",
                there.display(),
                space.free
            ),
        )),
        _ => Ok(()),
    }
}

/// For a folder whose lock is taken: by the work of this very store that did
/// not end with it, or by a store that runs elsewhere, as another node of the
/// instance with the same network disk does.
pub(super) fn folder_held(instance_id: &str, folder: &Path) -> anyhow::Error {
    let at = folder.display().to_string();
    let text = format!("the volume at {at} is in use by a running store");
    if super::finishing(instance_id, folder) {
        return refusal("busy", [], text);
    }
    refusal("folder_held", [("folder", at)], text)
}

/// For a path that is a file or leads through one: names the file.
pub(super) fn not_a_folder(path: &Path) -> anyhow::Error {
    let file = existing(path).display().to_string();
    let text = format!("{file} is not a directory");
    refusal("folder_is_file", [("folder", file)], text)
}

pub(super) fn no_access(folder: &Path, e: &std::io::Error) -> anyhow::Error {
    // No right given to an account helps on a disk nobody may write to.
    if e.kind() == std::io::ErrorKind::ReadOnlyFilesystem {
        return refusal(
            "folder_read_only",
            [("folder", folder.display().to_string())],
            format!("{} is on a disk mounted read only", folder.display()),
        );
    }
    refusal(
        "folder_no_access",
        [
            ("folder", folder.display().to_string()),
            ("account", account()),
        ],
        format!("{} cannot be written to: {e}", folder.display()),
    )
}

/// Whether this process may make files in `dir`; asked of the system, so that
/// nothing is written for the question. A file system mounted read only says
/// no here as well.
#[cfg(unix)]
fn may_write(dir: &Path) -> std::io::Result<()> {
    use std::os::unix::ffi::OsStrExt;
    let path = std::ffi::CString::new(dir.as_os_str().as_bytes())?;
    // SAFETY: the path is a string that ends with a zero byte and outlives
    // the call, which only reads it.
    if unsafe { libc::access(path.as_ptr(), libc::W_OK | libc::X_OK) } != 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(not(unix))]
fn may_write(dir: &Path) -> std::io::Result<()> {
    if std::fs::metadata(dir)?.permissions().readonly() {
        return Err(std::io::ErrorKind::PermissionDenied.into());
    }
    Ok(())
}

/// The system account this program works as: the one a folder has to be given
/// to.
fn account() -> String {
    ["USER", "LOGNAME", "USERNAME"]
        .iter()
        .find_map(|v| std::env::var(v).ok().filter(|v| !v.is_empty()))
        .unwrap_or_else(|| "tentaflow".to_string())
}

fn addresses(s: &S3NodeSettings) -> impl Iterator<Item = SocketAddr> + '_ {
    [Some(&s.bind), s.plain_bind.as_ref()]
        .into_iter()
        .flatten()
        .filter_map(|a| a.parse().ok())
}

/// Whether the listeners could open now. A port this very instance listens on
/// is its own: only the address is looked at then.
fn check_ports(instance_id: &str, s: &S3NodeSettings) -> Result<()> {
    let own: Vec<u16> = super::running(instance_id)
        .map(|run| addresses(&run.settings).map(|a| a.port()).collect())
        .unwrap_or_default();
    for wanted in addresses(s) {
        let mut probe = wanted;
        if own.contains(&wanted.port()) {
            probe.set_port(0);
        }
        let Err(e) = TcpListener::bind(probe) else {
            continue;
        };
        let port = wanted.port().to_string();
        let text = format!("bind {wanted}: {e}");
        return Err(match e.kind() {
            std::io::ErrorKind::AddrInUse => refusal("port_taken", [("port", port)], text),
            std::io::ErrorKind::PermissionDenied => {
                refusal("port_forbidden", [("port", port)], text)
            }
            _ => refusal(
                "address_wrong",
                [("address", wanted.ip().to_string())],
                text,
            ),
        });
    }
    Ok(())
}

/// A certificate of the administrator's own has to read; the node's own one is
/// made when it is missing.
fn check_certificate(s: &S3NodeSettings) -> Result<()> {
    let path = |p: &Option<String>| p.clone().filter(|p| !p.is_empty()).map(PathBuf::from);
    let (Some(cert), Some(key)) = (path(&s.tls_cert_path), path(&s.tls_key_path)) else {
        return Ok(());
    };
    server::tls_config(&cert, &key, TlsProvider::Ring)
        .map(|_| ())
        .map_err(|e| {
            refusal(
                "certificate_unreadable",
                [],
                format!("{} with {}: {e:#}", cert.display(), key.display()),
            )
        })
}

/// Settings for a node that is no host yet: a folder of its own on the disk
/// with the most room this program may write to, and a port nobody listens on.
/// Without any such folder the usual place is proposed, and [`check`] says
/// what is wrong with it.
pub fn propose(db: &DbPool, instance_id: &str, node_id: &str, data_dir: &Path) -> S3NodeSettings {
    let usable = |folder: &Path| {
        let written = folder.display().to_string();
        super::check_volume_location(db, instance_id, node_id, data_dir, &written)
            .and_then(|root| check_folder(&root, instance_id, false))
            .is_ok()
    };
    let folder = roomiest(places(), &names(instance_id), usable, |p| {
        space_of(p).map_or(0, |s| s.free)
    })
    .unwrap_or_else(|| usual_place().join(&names(instance_id)[0]));
    let mut s = super::default_settings(folder.display().to_string());
    // A program signs for one region, whichever node it talks to.
    let other = repo::s3_hosts(db, instance_id)
        .unwrap_or_default()
        .iter()
        .find_map(|(n, _)| super::node_settings(db, instance_id, n).ok().flatten());
    if let Some(other) = other {
        s.region = other.region;
    }
    let free = (FIRST_PORT..FIRST_PORT + PORTS)
        .find(|port| TcpListener::bind((IpAddr::from(Ipv4Addr::UNSPECIFIED), *port)).is_ok());
    if let Some(port) = free {
        s.bind = format!("0.0.0.0:{port}");
    }
    s
}

/// A second instance on the node gets a folder with its own name.
fn names(instance_id: &str) -> [String; 2] {
    [
        "tentaflow-s3".to_string(),
        format!("tentaflow-{instance_id}"),
    ]
}

fn usual_place() -> PathBuf {
    if cfg!(target_os = "linux") {
        return PathBuf::from("/srv");
    }
    crate::paths::tentaflow_home()
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("/"))
}

/// Where a folder for the files could be made: the usual place, beside the
/// program's own data, and every other disk.
fn places() -> Vec<PathBuf> {
    let mut out = vec![usual_place()];
    out.extend(
        crate::paths::tentaflow_home()
            .parent()
            .map(Path::to_path_buf),
    );
    let disks = sysinfo::Disks::new_with_refreshed_list();
    out.extend(disks.list().iter().map(|d| d.mount_point().to_path_buf()));
    // Directories the system keeps for itself, although they are disks of
    // their own on some machines.
    let system = [
        "/boot", "/dev", "/proc", "/run", "/snap", "/sys", "/System", "/tmp",
    ];
    out.retain(|p| !system.iter().any(|s| p.starts_with(s)));
    out
}

/// The folder with the most room, of the first usable name in each place. The
/// earlier place wins when the difference is none to speak of: two places on
/// one disk never have quite the same room from one moment to the next.
fn roomiest(
    places: Vec<PathBuf>,
    names: &[String],
    usable: impl Fn(&Path) -> bool,
    free: impl Fn(&Path) -> u64,
) -> Option<PathBuf> {
    let mut best: Option<(u64, PathBuf)> = None;
    for place in places {
        let Some(folder) = names.iter().map(|n| place.join(n)).find(|p| usable(p)) else {
            continue;
        };
        let room = free(&folder);
        if best.as_ref().is_none_or(|(b, _)| room > b + b / 100) {
            best = Some((room, folder));
        }
    }
    best.map(|(_, folder)| folder)
}

/// Turns the store on this node, which has settings for it, off or on. The
/// caller then starts or stops it ([`super::start`]).
pub fn switch(
    db: &DbPool,
    instance_id: &str,
    node_id: &str,
    on: bool,
    actor_user_id: &str,
) -> Result<()> {
    let mut settings = super::node_settings(db, instance_id, node_id)?.ok_or_else(|| {
        refusal(
            "no_such_node",
            [("node", node_id.to_string())],
            format!("node {node_id} is not a host of the instance"),
        )
    })?;
    settings.enabled = on;
    if on {
        let data_dir = super::instance_data_dir(instance_id)?;
        check(db, instance_id, node_id, &data_dir, &settings)?;
    }
    repo::s3_node_settings_set(
        db,
        instance_id,
        node_id,
        serde_json::to_value(&settings).context("S3 node settings")?,
        if on {
            "s3.instance.host_on"
        } else {
            "s3.instance.host_off"
        },
        actor_user_id,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The way out of a disk mounted read only is another one than of a folder
    /// of somebody else.
    #[cfg(unix)]
    #[test]
    fn a_disk_mounted_read_only_is_not_taken_for_a_missing_right() {
        let code = |errno| {
            let e = no_access(
                Path::new("/mnt/files"),
                &std::io::Error::from_raw_os_error(errno),
            );
            reason_of(&e).unwrap().code
        };
        assert_eq!(code(libc::EROFS), "folder_read_only");
        assert_eq!(code(libc::EACCES), "folder_no_access");
    }

    /// The folder is proposed on the disk with the most room, under a second
    /// name where another store has the first, and never where it could not
    /// be used.
    #[test]
    fn the_roomiest_disk_is_proposed() {
        let places = || {
            ["/srv", "/home", "/mnt/big", "/mnt/locked"]
                .map(PathBuf::from)
                .to_vec()
        };
        let names = names("s3-0a1b2c3d");
        let free = |p: &Path| match p {
            p if p.starts_with("/mnt/big") => 900,
            p if p.starts_with("/mnt/locked") => 9000,
            // One disk, read a moment later.
            p if p.starts_with("/home") => 101,
            _ => 100,
        };
        let pick = |usable: &dyn Fn(&Path) -> bool| {
            roomiest(places(), &names, usable, free).map(|p| p.display().to_string())
        };
        let open = |p: &Path| !p.starts_with("/mnt/locked");
        assert_eq!(pick(&open).unwrap(), "/mnt/big/tentaflow-s3");
        let first_taken = |p: &Path| open(p) && p != Path::new("/mnt/big/tentaflow-s3");
        assert_eq!(
            pick(&first_taken).unwrap(),
            "/mnt/big/tentaflow-s3-0a1b2c3d"
        );
        let small = |p: &Path| open(p) && !p.starts_with("/mnt/big");
        assert_eq!(pick(&small).unwrap(), "/srv/tentaflow-s3");
        assert_eq!(pick(&|_| false), None);
    }
}
