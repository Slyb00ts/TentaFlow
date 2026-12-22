// =============================================================================
// File: s3/volume_crypt.rs - is the volume of an S3 instance encrypted at
//       the block or file system level? (SUM/lakehouse/PLAN-LH01-TENTAFLOW-S3.md,
//       owner decision P10.)
//
//       SSE-S3 encrypts object data only: object names, metadata, tags and
//       checksums stay in plain in the bucket databases. Personal data
//       therefore needs an encrypted volume, and the console warns when a
//       bucket made from a personal-data space template lives on a volume
//       that is not known to be encrypted.
//
//       Linux: the mount holding the path (`/proc/self/mountinfo`, longest
//       mount point), then
//         - ZFS: `zfs get -H -o value encryption <dataset>` ("off" or a
//           cipher);
//         - a block device: its device-mapper stack in sysfs, followed down
//           through `slaves/`: a dm-crypt target (dm uuid `CRYPT-LUKS1`,
//           `CRYPT-LUKS2`, `CRYPT-PLAIN`, `CRYPT-BITLK`, `CRYPT-TCRYPT`) is
//           encrypted; dm-integrity and dm-verity (`CRYPT-INTEGRITY`,
//           `CRYPT-VERITY`, which encrypt nothing), LVM, MD RAID and
//           multipath are encrypted only when every device below is; a
//           plain disk or partition with no crypt layer is not encrypted
//           (an encrypting array or self-encrypting disk is invisible here
//           and also counts as not encrypted, the safe direction);
//         - btrfs (a virtual device number, possibly several devices): every
//           member listed in `/sys/fs/btrfs/<fsid>/devices`, classified as
//           above; encrypted only when every member is.
//       Every mount below the path counts too (a `data/` on another disk):
//       the volume is encrypted only when all of them are. Anything else
//       (network and FUSE file systems, loop devices, other virtual device
//       numbers, a path that does not resolve, a sysfs entry that does not
//       read, another OS) is `unknown`: the answer is never a guess, and an
//       incomplete reading never gives "encrypted" or "not encrypted"
//       (audit S3-6-2 N8, W9). A LUKS mapping with `cipher_null` (during
//       `cryptsetup reencrypt --encrypt`) is not told apart from a real one.
// =============================================================================

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// What is known about the encryption of a volume.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    Encrypted,
    NotEncrypted,
    Unknown,
}

impl State {
    pub fn as_str(self) -> &'static str {
        match self {
            State::Encrypted => "encrypted",
            State::NotEncrypted => "not_encrypted",
            State::Unknown => "unknown",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VolumeEncryption {
    pub state: State,
    /// How it was found (mount point, file system, device, dm uuid kind).
    pub detail: String,
}

impl VolumeEncryption {
    fn new(state: State, detail: impl Into<String>) -> Self {
        Self {
            state,
            detail: detail.into(),
        }
    }
}

/// An answer is reused this long (a `zfs` call and sysfs reads per bucket
/// view would be wasted; volumes are not re-encrypted under a running node).
const CACHE_TTL: Duration = Duration::from_secs(600);

/// The encryption of the volume holding `path` on this node (cached).
pub fn detect(path: &Path) -> VolumeEncryption {
    static CACHE: parking_lot::Mutex<Vec<(PathBuf, Instant, VolumeEncryption)>> =
        parking_lot::Mutex::new(Vec::new());
    // A path that does not resolve would be classified by the mount above
    // it, which is not where the data lives.
    let path = match std::fs::canonicalize(path) {
        Ok(p) => p,
        Err(e) => {
            return VolumeEncryption::new(
                State::Unknown,
                format!("{}: path not accessible ({e})", path.display()),
            )
        }
    };
    if let Some((_, _, v)) = CACHE
        .lock()
        .iter()
        .find(|(p, at, _)| *p == path && at.elapsed() < CACHE_TTL)
    {
        return v.clone();
    }
    let v = detect_uncached(&path);
    let mut cache = CACHE.lock();
    cache.retain(|(p, at, _)| *p != path && at.elapsed() < CACHE_TTL);
    cache.push((path, Instant::now(), v.clone()));
    v
}

#[cfg(target_os = "linux")]
fn detect_uncached(path: &Path) -> VolumeEncryption {
    detect_in(Path::new("/"), path, &zfs_encryption)
}

#[cfg(not(target_os = "linux"))]
fn detect_uncached(_path: &Path) -> VolumeEncryption {
    VolumeEncryption::new(State::Unknown, "volume encryption is checked on Linux only")
}

/// Where the `zfs` tool is looked for: never through `PATH`, which the
/// service's environment may point anywhere.
#[cfg(target_os = "linux")]
const ZFS_PATHS: &[&str] = &["/usr/sbin/zfs", "/sbin/zfs", "/usr/local/sbin/zfs"];

/// `zfs get -H -o value encryption <dataset>`; `None` when it cannot run.
#[cfg(target_os = "linux")]
fn zfs_encryption(dataset: &str) -> Option<String> {
    let zfs = ZFS_PATHS.iter().find(|p| Path::new(p).is_file())?;
    let out = std::process::Command::new(zfs)
        .args(["get", "-H", "-o", "value", "encryption", dataset])
        .stdin(std::process::Stdio::null())
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let v = String::from_utf8_lossy(&out.stdout).trim().to_string();
    (!v.is_empty()).then_some(v)
}

/// One line of `mountinfo`.
struct Mount {
    major_minor: String,
    mount_point: PathBuf,
    fstype: String,
    source: String,
}

/// `\040`-style octal escapes of mountinfo paths.
fn unescape(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'\\' && i + 4 <= b.len() {
            let oct = &b[i + 1..i + 4];
            if oct.iter().all(|c| (b'0'..=b'7').contains(c)) {
                let v = oct
                    .iter()
                    .fold(0u16, |acc, c| acc * 8 + u16::from(c - b'0'));
                if let Ok(v) = u8::try_from(v) {
                    out.push(v);
                    i += 4;
                    continue;
                }
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn parse_mountinfo(text: &str) -> Vec<Mount> {
    text.lines()
        .filter_map(|line| {
            let (left, right) = line.split_once(" - ")?;
            let l: Vec<&str> = left.split(' ').collect();
            let r: Vec<&str> = right.split(' ').collect();
            if l.len() < 5 || r.len() < 2 {
                return None;
            }
            Some(Mount {
                major_minor: l[2].to_string(),
                mount_point: PathBuf::from(unescape(l[4])),
                fstype: r[0].to_string(),
                source: unescape(r[1]),
            })
        })
        .collect()
}

/// The mount holding `path`: the longest mount point that is a prefix of it
/// (component-wise); of equal ones the last (it shadows the others).
fn mount_of<'a>(mounts: &'a [Mount], path: &Path) -> Option<&'a Mount> {
    let mut best: Option<&Mount> = None;
    for m in mounts {
        if !path.starts_with(&m.mount_point) {
            continue;
        }
        let longer = best.is_none_or(|b| {
            m.mount_point.components().count() >= b.mount_point.components().count()
        });
        if longer {
            best = Some(m);
        }
    }
    best
}

/// `root` stands for `/` (tests use a fake tree of `proc` and `sys`).
pub(crate) fn detect_in(
    root: &Path,
    path: &Path,
    zfs: &dyn Fn(&str) -> Option<String>,
) -> VolumeEncryption {
    let Ok(text) = std::fs::read_to_string(root.join("proc/self/mountinfo")) else {
        return VolumeEncryption::new(State::Unknown, "mount table unreadable");
    };
    let mounts = parse_mountinfo(&text);
    let Some(m) = mount_of(&mounts, path) else {
        return VolumeEncryption::new(State::Unknown, "no mount holds the volume");
    };
    let mut v = of_mount(root, m, zfs);
    // Mounts below the path hold part of the volume as well.
    for under in mounts
        .iter()
        .filter(|u| u.mount_point != path && u.mount_point.starts_with(path))
    {
        let u = of_mount(root, under, zfs);
        v.state = combine(v.state, u.state);
        v.detail = format!("{}; {}", v.detail, u.detail);
    }
    v
}

/// Both parts encrypted: encrypted; one not: not; otherwise unknown.
fn combine(a: State, b: State) -> State {
    match (a, b) {
        (State::NotEncrypted, _) | (_, State::NotEncrypted) => State::NotEncrypted,
        (State::Unknown, _) | (_, State::Unknown) => State::Unknown,
        _ => State::Encrypted,
    }
}

fn of_mount(root: &Path, m: &Mount, zfs: &dyn Fn(&str) -> Option<String>) -> VolumeEncryption {
    let at = m.mount_point.display();
    match m.fstype.as_str() {
        "zfs" => match zfs(&m.source) {
            Some(v) if v == "off" => VolumeEncryption::new(
                State::NotEncrypted,
                format!("{at}: ZFS dataset {} without encryption", m.source),
            ),
            Some(v) if v != "-" => VolumeEncryption::new(
                State::Encrypted,
                format!("{at}: ZFS dataset {} encrypted ({v})", m.source),
            ),
            _ => VolumeEncryption::new(
                State::Unknown,
                format!("{at}: ZFS dataset {}, encryption not readable", m.source),
            ),
        },
        "btrfs" => btrfs(root, m),
        "ext2" | "ext3" | "ext4" | "xfs" | "f2fs" | "jfs" | "reiserfs" => {
            if m.major_minor.starts_with("0:") {
                // A virtual device number (some bind setups).
                return VolumeEncryption::new(
                    State::Unknown,
                    format!("{at}: {} on {}, device not traceable", m.fstype, m.source),
                );
            }
            let dev = root.join("sys/dev/block").join(&m.major_minor);
            let (state, what) = classify(root, &dev, 0);
            VolumeEncryption::new(
                state,
                format!("{at}: {} on {} ({what})", m.fstype, m.source),
            )
        }
        other => VolumeEncryption::new(
            State::Unknown,
            format!("{at}: file system {other}, encryption not determinable here"),
        ),
    }
}

/// btrfs reports a virtual device number and may span several devices. Its
/// members are listed in `/sys/fs/btrfs/<fsid>/devices`; the file system is
/// the one whose list holds the mounted device (`/dev/mapper/x` resolved to
/// its `dm-N`), and it is encrypted only when every member is.
fn btrfs(root: &Path, m: &Mount) -> VolumeEncryption {
    let at = m.mount_point.display();
    let source = Path::new(&m.source);
    let device = std::fs::canonicalize(root.join(source.strip_prefix("/").unwrap_or(source)))
        .ok()
        .and_then(|p| p.file_name().map(|n| n.to_owned()))
        .or_else(|| source.file_name().map(|n| n.to_owned()));
    let members = device.and_then(|dev| {
        std::fs::read_dir(root.join("sys/fs/btrfs"))
            .ok()?
            .filter_map(|e| e.ok())
            .map(|fs| fs.path().join("devices"))
            .find(|devices| devices.join(&dev).symlink_metadata().is_ok())
    });
    let Some(members) = members else {
        return VolumeEncryption::new(
            State::Unknown,
            format!("{at}: btrfs on {}, devices not traceable", m.source),
        );
    };
    let (state, what) = below(root, &members, 0, "btrfs");
    VolumeEncryption::new(state, format!("{at}: btrfs on {} ({what})", m.source))
}

/// The encryption of one block device in sysfs, following its stack down.
fn classify(root: &Path, dev: &Path, depth: usize) -> (State, String) {
    let name = dev
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    if depth > 8 || !dev.is_dir() {
        return (State::Unknown, format!("device {name} not found in sysfs"));
    }
    if dev.join("dm").is_dir() {
        let Ok(uuid) = std::fs::read_to_string(dev.join("dm/uuid")) else {
            return (
                State::Unknown,
                format!("{name}: device-mapper uuid not readable"),
            );
        };
        let uuid = uuid.trim();
        let mut parts = uuid.split('-');
        let (target, kind) = (parts.next().unwrap_or(""), parts.next().unwrap_or(""));
        // dm-integrity and dm-verity also name themselves `CRYPT-`.
        if target == "CRYPT" && ["LUKS1", "LUKS2", "PLAIN", "BITLK", "TCRYPT"].contains(&kind) {
            return (State::Encrypted, format!("dm-crypt {kind}"));
        }
        let what = if target == "CRYPT" {
            format!("device-mapper {kind}")
        } else {
            format!(
                "device-mapper {}",
                if target.is_empty() { "?" } else { target }
            )
        };
        return below(root, &dev.join("slaves"), depth, &what);
    }
    if dev.join("md").is_dir() {
        return below(root, &dev.join("slaves"), depth, "MD RAID");
    }
    let real_name = std::fs::canonicalize(dev)
        .ok()
        .and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()))
        .unwrap_or(name);
    if dev.join("loop").is_dir()
        || ["loop", "nbd", "rbd", "zram", "ram"]
            .iter()
            .any(|p| real_name.starts_with(p))
    {
        return (
            State::Unknown,
            format!("{real_name}: backing store not traceable"),
        );
    }
    (
        State::NotEncrypted,
        format!("plain block device {real_name}, no dm-crypt layer"),
    )
}

/// A stacked device is encrypted when every device below it (the entries of
/// `members`, named as in `/sys/class/block`) is.
fn below(root: &Path, members: &Path, depth: usize, what: &str) -> (State, String) {
    let Ok(rd) = std::fs::read_dir(members) else {
        return (
            State::Unknown,
            format!("{what}: devices below not readable"),
        );
    };
    // A member that does not read leaves the list incomplete: unknown.
    let Ok(mut names) = rd
        .map(|e| e.map(|e| e.file_name().to_string_lossy().into_owned()))
        .collect::<std::io::Result<Vec<String>>>()
    else {
        return (
            State::Unknown,
            format!("{what}: devices below not readable"),
        );
    };
    names.sort();
    if names.is_empty() {
        return (State::Unknown, format!("{what}: no devices below"));
    }
    let mut parts = Vec::new();
    let mut state = State::Encrypted;
    for n in &names {
        let (s, d) = classify(root, &root.join("sys/class/block").join(n), depth + 1);
        state = combine(state, s);
        parts.push(format!("{n}: {d}"));
    }
    (state, format!("{what} over [{}]", parts.join("; ")))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(root: &Path, rel: &str, text: &str) {
        let p = root.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    }

    /// LUKS directly and under LVM, plain partitions and LVM over them,
    /// ZFS with and without encryption, btrfs by its members, nested mounts,
    /// and everything that cannot be determined, against a fake `/proc` and
    /// `/sys`.
    #[test]
    fn volume_encryption_is_read_from_the_device_stack_and_never_guessed() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        file(
            root,
            "proc/self/mountinfo",
            "1 0 8:1 / / rw - ext4 /dev/sda1 rw\n\
             36 1 253:0 / /data rw,relatime shared:1 - ext4 /dev/mapper/data rw\n\
             37 36 8:2 / /data/inner rw - xfs /dev/sda2 rw\n\
             38 1 0:50 / /tank/s3 rw - zfs tank/s3 rw,xattr\n\
             39 1 0:51 / /tank/plain rw - zfs tank/plain rw\n\
             40 1 0:52 / /tank/odd rw - zfs tank/odd rw\n\
             41 1 0:53 / /net rw - nfs4 srv:/export rw\n\
             42 1 253:1 / /lvm rw - xfs /dev/mapper/vg-lv rw\n\
             43 1 253:2 / /lvmplain rw - xfs /dev/mapper/vg2-lv rw\n\
             44 1 0:54 / /btr rw - btrfs /dev/sdb1 rw\n\
             45 1 253:3 / /mixed rw - ext4 /dev/mapper/vg3-lv rw\n\
             46 1 7:0 / /loop rw - ext4 /dev/loop0 rw\n\
             47 1 9:9 / /gone rw - ext4 /dev/sdz rw\n\
             48 1 253:0 / /with\\040space rw - ext4 /dev/mapper/data rw\n\
             49 1 0:56 / /btrcrypt rw - btrfs /dev/mapper/luks-b rw\n\
             50 1 0:57 / /btrmixed rw - btrfs /dev/sdf1 rw\n\
             51 1 253:4 / /integrity rw - xfs /dev/mapper/int rw\n\
             52 1 253:5 / /verity rw - ext4 /dev/mapper/ver rw\n\
             53 1 253:6 / /nouuid rw - ext4 /dev/mapper/odd rw\n\
             54 1 253:0 / /vol2 rw - ext4 /dev/mapper/data rw\n\
             55 54 8:2 / /vol2/data rw - xfs /dev/sda2 rw\n\
             56 1 253:7 / /tcrypt rw - ext4 /dev/mapper/tc rw\n",
        );
        // Audit S3-6-2 N8: dm-integrity names itself CRYPT- and encrypts
        // nothing; dm-verity over LUKS is encrypted below; a dm device
        // whose uuid does not read is unknown (W9), never "plain".
        file(root, "sys/dev/block/253:4/dm/uuid", "CRYPT-INTEGRITY-int\n");
        file(root, "sys/dev/block/253:4/slaves/sda3", "");
        file(root, "sys/class/block/sda3/partition", "3\n");
        file(root, "sys/dev/block/253:5/dm/uuid", "CRYPT-VERITY-ver\n");
        file(root, "sys/dev/block/253:5/slaves/dm-9", "");
        file(root, "sys/class/block/dm-9/dm/uuid", "CRYPT-LUKS2-d\n");
        std::fs::create_dir_all(root.join("sys/dev/block/253:6/dm/uuid")).unwrap();
        file(root, "sys/dev/block/253:7/dm/uuid", "CRYPT-TCRYPT-tc\n");
        file(
            root,
            "sys/dev/block/253:0/dm/uuid",
            "CRYPT-LUKS2-0123-data\n",
        );
        file(root, "sys/dev/block/8:1/partition", "1\n");
        file(root, "sys/dev/block/8:2/partition", "2\n");
        file(root, "sys/dev/block/253:1/dm/uuid", "LVM-abc\n");
        file(root, "sys/dev/block/253:1/slaves/dm-5", "");
        file(root, "sys/class/block/dm-5/dm/uuid", "CRYPT-LUKS1-77-pv\n");
        file(root, "sys/dev/block/253:2/dm/uuid", "LVM-def\n");
        file(root, "sys/dev/block/253:2/slaves/sdd1", "");
        file(root, "sys/class/block/sdd1/partition", "1\n");
        file(root, "sys/dev/block/253:3/dm/uuid", "LVM-ghi\n");
        file(root, "sys/dev/block/253:3/slaves/dm-6", "");
        file(root, "sys/dev/block/253:3/slaves/sde1", "");
        file(root, "sys/class/block/dm-6/dm/uuid", "CRYPT-LUKS2-88-pv\n");
        file(root, "sys/class/block/sde1/partition", "1\n");
        file(root, "sys/dev/block/7:0/loop/backing_file", "/img\n");
        // btrfs: the members of the file system that lists the mounted
        // device; /btrmixed has a LUKS member and a plain one.
        file(root, "sys/fs/btrfs/f2/devices/dm-7", "");
        file(root, "sys/class/block/dm-7/dm/uuid", "CRYPT-LUKS2-b\n");
        file(root, "sys/fs/btrfs/f3/devices/dm-8", "");
        file(root, "sys/fs/btrfs/f3/devices/sdf1", "");
        file(root, "sys/class/block/dm-8/dm/uuid", "CRYPT-LUKS2-c\n");
        file(root, "sys/class/block/sdf1/partition", "1\n");
        #[cfg(unix)]
        {
            file(root, "dev/dm-7", "");
            std::fs::create_dir_all(root.join("dev/mapper")).unwrap();
            std::os::unix::fs::symlink("../dm-7", root.join("dev/mapper/luks-b")).unwrap();
        }
        let zfs = |ds: &str| match ds {
            "tank/s3" => Some("aes-256-gcm".to_string()),
            "tank/plain" => Some("off".to_string()),
            _ => None,
        };
        let state = |p: &str| detect_in(root, Path::new(p), &zfs).state;
        assert_eq!(state("/data/s3/vol"), State::Encrypted);
        assert_eq!(
            state("/data/inner/vol"),
            State::NotEncrypted,
            "nested plain mount"
        );
        assert_eq!(state("/lvm/vol"), State::Encrypted, "LVM on LUKS");
        assert_eq!(
            state("/lvmplain/vol"),
            State::NotEncrypted,
            "LVM on a partition"
        );
        assert_eq!(
            state("/mixed/vol"),
            State::NotEncrypted,
            "one PV not encrypted"
        );
        assert_eq!(state("/tank/s3/vol"), State::Encrypted);
        assert_eq!(state("/tank/plain/vol"), State::NotEncrypted);
        assert_eq!(state("/tank/odd/vol"), State::Unknown, "zfs did not answer");
        assert_eq!(state("/net/vol"), State::Unknown);
        assert_eq!(
            state("/btr/vol"),
            State::Unknown,
            "btrfs members not listed"
        );
        assert_eq!(
            state("/btrmixed/vol"),
            State::NotEncrypted,
            "btrfs with one plain member"
        );
        #[cfg(unix)]
        assert_eq!(
            state("/btrcrypt/vol"),
            State::Encrypted,
            "btrfs on LUKS through /dev/mapper"
        );
        assert_eq!(state("/loop/vol"), State::Unknown);
        assert_eq!(state("/gone/vol"), State::Unknown, "device not in sysfs");
        assert_eq!(state("/with space/vol"), State::Encrypted);
        assert_eq!(state("/integrity/vol"), State::NotEncrypted, "dm-integrity");
        assert_eq!(
            state("/verity/vol"),
            State::Encrypted,
            "dm-verity over LUKS"
        );
        assert_eq!(state("/nouuid/vol"), State::Unknown, "dm uuid unreadable");
        assert_eq!(state("/tcrypt/vol"), State::Encrypted);
        // A plain mount below the volume path: part of the volume is plain.
        assert_eq!(state("/vol2"), State::NotEncrypted, "plain data/ below");
        assert_eq!(state("/vol2/data/x"), State::NotEncrypted);
        assert_eq!(
            state("/srv/vol"),
            State::NotEncrypted,
            "root on a partition"
        );
        let d = detect_in(root, Path::new("/lvm/vol"), &zfs).detail;
        assert!(d.contains("LUKS1"), "{d}");

        // No mount table, or nothing mounted at all: unknown.
        let empty = tempfile::tempdir().unwrap();
        assert_eq!(
            detect_in(empty.path(), Path::new("/data"), &zfs).state,
            State::Unknown
        );
        file(empty.path(), "proc/self/mountinfo", "");
        assert_eq!(
            detect_in(empty.path(), Path::new("/data"), &zfs).state,
            State::Unknown
        );
    }

    /// Audit S3-6-2 W9: a volume path that does not resolve (not mounted,
    /// removed) is unknown, not the state of the mount above it.
    #[test]
    fn a_path_that_does_not_resolve_is_unknown() {
        let v = detect(Path::new("/nonexistent-tentaflow-s3-volume/vol"));
        assert_eq!(v.state, State::Unknown, "{}", v.detail);
        assert!(v.detail.contains("not accessible"), "{}", v.detail);
    }
}
