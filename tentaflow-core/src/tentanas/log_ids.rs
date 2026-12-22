// =============================================================================
// File: tentanas/log_ids.rs - a job log names things; it never carries an id
//       (owner decision 2026-09-26).
//
// Every line a job writes goes through `JobHandle::log`, and every line is
// passed through `LogNames::scrub` there, whoever composed it: the core's own
// sentences, a catalog command's argv (`$ zpool create … /dev/disk/by-id/…`)
// and whatever a tool printed on stdout/stderr. What an id is, and what it
// is replaced with:
//
// - a `/dev/disk/by-*/…` path names its disk by the kernel name
//   (`/dev/sdb`, `/dev/nvme0n1p1`): from the live inventory, else from the
//   link itself on this node; a gone disk is its model; a link nothing
//   resolves keeps its directory and loses its basename;
// - a bare by-id name (`ata-…`, `nvme-…`, `usb-…`, `virtio-…`, `wwn-…`,
//   `scsi-…`), a filesystem or partition UUID of any length and a `zfs-<hex>`
//   partition label are named the same way: the inventory first, then the
//   link under `/dev/disk/by-{id,uuid,partuuid,partlabel}` on this node;
// - an Elastic Array's id is its name, a member filesystem's UUID the member
//   disk's kernel name, a known pool's GUID the pool's name;
// - whatever is still shaped like an id - a UUID (a job, an operation, a
//   filesystem), an MBR PARTUUID or vfat UUID, a 32+ hex run, a by-id
//   name, a `0x…`/`naa.`/`eui.`/`t10.` WWN, a `zfs-<hex>` label - is
//   `HIDDEN`.
//
// Never hidden (critic wave 9a, MINOR 1/2): a plain decimal number (a size,
// a count, a timestamp), and a name a person chose - a pool, array, share or
// target name this node knows is kept as it is, and a by-id prefix is an id
// only with a by-id body behind it (`ata-archive` is a pool name, `ata-WDC_…
// _WD-WCC7K1234567` is a disk).
//
// The one exception to "plain decimals stay": a 17-20 digit decimal is
// hidden, because that is a ZFS GUID's length (a random 64-bit number). The
// price is that a counter or a nanosecond timestamp of that length is hidden
// too (1.7e16 ns is only 197 days of uptime, so `CLOCK_BOOTTIME` in ns and a
// Unix time in ns are both hidden); a size is not (10^16 bytes is 8.9 PiB).
// Nothing TentaNas writes into a job log prints such a counter.
//
// A dataset path (`tank/usb-backup_2024/sn-A1B2`) is kept segment by
// segment only when its first segment is a pool this node knows: the rest
// are dataset and snapshot names a person chose. A strong id shape later in
// such a path (a UUID, a 32+ hex run, a WWN, a ZFS GUID) is still named or
// hidden (critic wave 9a round 3). An array, share or target name is kept
// as a whole token, never as the head of a path.
//
// `HIDDEN` is a language-neutral token the screen words in the reader's
// language (`jobLogLines`, format.js). The screen scrubs every line again
// when it paints it (`scrubIds`, machine-id.js): the backstop for rows
// written before this, not the rule.
// =============================================================================

use std::collections::{HashMap, HashSet};
use std::sync::OnceLock;

use regex::Regex;

use crate::db::DbPool;

/// What an id nothing names reads as: a token, not a word - the screen shows
/// it in the reader's language.
pub const HIDDEN: &str = "⟦id⟧";

/// Characters that end a token in free text. `:` is one of them so the
/// value of a `"wwn":"…"` pair or a `…:uuid:…` NQN is its own token.
const DELIMITERS: &[char] = &['\'', '"', '`', '„', '”', '«', '»', '(', ')', '[', ']', '{', '}', '<', '>', ',', ';', '|', '=', ':'];

/// Where a bare id may be looked up as a link on this node.
const LINK_DIRS: &[&str] = &["/dev/disk/by-id", "/dev/disk/by-uuid", "/dev/disk/by-partuuid", "/dev/disk/by-partlabel"];

fn uuid_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?i)[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}").expect("uuid regex")
    })
}

fn by_path_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r#"/dev/disk/by-([a-z]+)/([^\s'"`()\[\]{}<>,;|=]+)"#).expect("by-path regex")
    })
}

fn is_hex(s: &str) -> bool {
    !s.is_empty() && s.chars().all(|c| c.is_ascii_hexdigit())
}

/// `base` without a by-id partition suffix (`-part2`), and that suffix.
fn split_partition(base: &str) -> (&str, Option<&str>) {
    match base.rsplit_once("-part") {
        Some((disk, part)) if !part.is_empty() && part.chars().all(|c| c.is_ascii_digit()) => (disk, Some(part)),
        _ => (base, None),
    }
}

/// A by-id body: `<model>_<serial>` whose last part has a digit (udev's
/// `ata-`, `scsi-SATA_`, `nvme-`, `usb-…-0:0` names), or a long hex run
/// (`scsi-3…`, `wwn-…`).
fn by_id_body(rest: &str) -> bool {
    let rest = rest.split(':').next().unwrap_or(rest);
    let rest = rest.strip_suffix("-0").unwrap_or(rest);
    if is_hex(rest.trim_start_matches("0x")) && rest.trim_start_matches("0x").len() >= 12 {
        return true;
    }
    rest.rsplit_once('_').is_some_and(|(model, serial)| {
        !model.is_empty() && serial.len() >= 6 && serial.chars().any(|c| c.is_ascii_digit())
            && serial.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '.')
    })
}

/// Whether one bare token (no delimiters, no path separator) is shaped like
/// an id. A plain decimal number never is.
fn is_id_token(token: &str) -> bool {
    let (token, _) = split_partition(token);
    if token.is_empty() {
        return false;
    }
    // A decimal is an id only at a ZFS GUID's length (a random 64-bit
    // number, 17-20 digits nearly always): a size of 10^16 bytes is 8.9 PiB,
    // so sizes, counts and timestamps stay readable (critic wave 9a, R2).
    if token.chars().all(|c| c.is_ascii_digit()) {
        return (17..=20).contains(&token.len());
    }
    if token.len() >= 32 && is_hex(token) {
        return true;
    }
    let lower = token.to_ascii_lowercase();
    if let Some(hex) = lower.strip_prefix("0x") {
        return hex.len() >= 16 && is_hex(hex);
    }
    // MBR PARTUUID (`0a1b2c3d-01`) and vfat UUID (`ABCD-1234`): only with a
    // hex letter, so a range of plain numbers stays.
    let has_letter = lower.chars().any(|c| ('a'..='f').contains(&c));
    if let Some((a, b)) = lower.split_once('-') {
        if has_letter && is_hex(a) && is_hex(b) && ((a.len() == 8 && b.len() == 2) || (a.len() == 4 && b.len() == 4)) {
            return true;
        }
    }
    if let Some(hex) = lower.strip_prefix("zfs-") {
        return hex.len() >= 12 && is_hex(hex);
    }
    for prefix in ["dm-uuid-", "md-uuid-", "lvm-pv-uuid-", "nvme-eui.", "nvme-uuid.", "nvme-nvme."] {
        if lower.starts_with(prefix) {
            return true;
        }
    }
    for prefix in ["eui.", "naa.", "wwn-"] {
        if let Some(rest) = lower.strip_prefix(prefix) {
            let rest = rest.trim_start_matches("0x");
            return rest.len() >= 16 && is_hex(rest);
        }
    }
    if let Some(rest) = lower.strip_prefix("t10.") {
        return rest.len() >= 8;
    }
    // TentaNas's own disk id for a disk with a serial and no WWN
    // (`disks::disk_id`): `sn-<serial>`.
    if let Some(serial) = lower.strip_prefix("sn-") {
        return serial.len() >= 6 && serial.chars().any(|c| c.is_ascii_digit())
            && serial.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'));
    }
    for prefix in ["ata-", "scsi-", "nvme-", "usb-", "virtio-", "mmc-", "ieee1394-", "memstick-"] {
        if lower.starts_with(prefix) {
            return by_id_body(&token[prefix.len()..]);
        }
    }
    false
}

/// An id shape nobody chooses as a dataset or snapshot name (a UUID never
/// gets here: `uuid_re` names or hides it earlier, in the whole line): a ZFS GUID's
/// 17-20 digits, a 32+ hex run, a `0x…` / `naa.` / `eui.` / `wwn-` WWN, a
/// `zfs-<hex>` label, a device-mapper / md / LVM / NVMe uuid name. The weaker
/// shapes (`<model>_<serial>`, `sn-…`, `t10.…`, short hex-dash forms) are a
/// person's name inside a known pool's dataset path.
fn is_strong_id_token(token: &str) -> bool {
    if !is_id_token(token) {
        return false;
    }
    let (token, _) = split_partition(token);
    let lower = token.to_ascii_lowercase();
    token.chars().all(|c| c.is_ascii_digit())
        || (token.len() >= 32 && is_hex(token))
        || ["0x", "naa.", "eui.", "wwn-", "zfs-", "dm-uuid-", "md-uuid-", "lvm-pv-uuid-", "nvme-eui.", "nvme-uuid.", "nvme-nvme."]
            .iter()
            .any(|p| lower.starts_with(p))
}

/// Whether a token is worth looking up as a link on this node: an id shape,
/// or a by-id prefix whose body is not recognisable (a `virtio-` serial the
/// admin chose).
fn link_candidate(token: &str) -> bool {
    let lower = token.to_ascii_lowercase();
    is_id_token(token)
        || ["ata-", "scsi-", "nvme-", "usb-", "virtio-", "mmc-", "wwn-", "sn-"].iter().any(|p| lower.starts_with(p))
}

/// `name` with partition `part` appended the way the kernel names it:
/// `sdb` + 1 → `sdb1`, `nvme0n1` + 1 → `nvme0n1p1`.
fn partition_name(name: &str, part: &str) -> String {
    if name.ends_with(|c: char| c.is_ascii_digit()) {
        format!("{name}p{part}")
    } else {
        format!("{name}{part}")
    }
}

/// How a link is resolved on this node: a path → the device it points at.
type Resolve<'a> = &'a dyn Fn(&str) -> Option<String>;

/// The names one scrub replaces ids with. Built per `JobHandle::log` call:
/// a handful of keyed reads, and the inventory is already in memory.
#[derive(Debug, Default, Clone)]
pub struct LogNames {
    /// id (lower-cased for UUIDs and hex) → the name shown instead.
    names: HashMap<String, String>,
    /// The ids whose name is a kernel device name (`sdb`), which a by-id
    /// path turns into `/dev/sdb`; a model or an array name is not one.
    devices: HashSet<String>,
    /// Serial → (the name shown, whether it is a kernel device name): a by-id
    /// name of any scheme that ends in a disk's serial is that disk.
    serials: Vec<(String, String, bool)>,
    /// Names a person chose (pools, arrays, shares, targets): never hidden.
    keep: HashSet<String>,
    /// The pools among them: a path whose first segment is one of these is a
    /// dataset path.
    pools: HashSet<String>,
}

impl LogNames {
    /// Everything this node can name: the live disks, the disks it has seen
    /// before, its known pools, its Elastic Arrays and their members'
    /// filesystems, its shares and targets. A read that fails leaves those
    /// ids to `HIDDEN` - never to themselves.
    pub fn load(db: &DbPool) -> Self {
        let mut out = Self::default();
        let live = super::disks::snapshot().0;
        let mut kernel_of_disk: HashMap<String, String> = HashMap::new();
        for d in &live {
            if d.name.is_empty() {
                continue;
            }
            kernel_of_disk.insert(d.disk_id.clone(), d.name.clone());
            out.insert_device(&d.disk_id, &d.name);
            if let Some(wwn) = d.wwn.as_deref().filter(|w| !w.is_empty()) {
                out.insert_device(wwn, &d.name);
                out.insert_device(&format!("wwn-{wwn}"), &d.name);
            }
            // Six characters at least: a short serial (a USB bridge's
            // `0000`) is also an ordinary word or number of tool output.
            if d.serial.len() >= 6 {
                out.insert_device(&d.serial, &d.name);
                out.serials.push((d.serial.clone(), d.name.clone(), true));
            }
        }
        if let Ok(pools) = super::db::known_pools(db) {
            for (name, guid) in pools {
                out.insert(&guid, &name);
                out.keep_pool(&name);
            }
        }
        let Ok(conn) = db.read() else {
            // A leaf zpool names by its GUID: the name the node knows it by.
            for (guid, name, _) in super::pools::named_leaf_guids() {
                out.insert(&guid, &name);
            }
            return out;
        };
        // Gone disks by the kernel name they were last seen under, for the
        // leaves below.
        let mut gone_by_name: HashMap<String, Vec<String>> = HashMap::new();
        if let Ok(mut stmt) = conn.prepare("SELECT disk_id, name, model FROM nas_disks") {
            if let Ok(rows) = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?))) {
                for (disk_id, name, model) in rows.flatten() {
                    if kernel_of_disk.contains_key(&disk_id) || name.is_empty() || model.trim().is_empty() {
                        continue;
                    }
                    gone_by_name.entry(name).or_default().push(model.trim().to_string());
                }
            }
        }
        // A disk that is gone: its model, never its old kernel name.
        if let Ok(mut stmt) = conn.prepare("SELECT disk_id, model, serial, wwn FROM nas_disks") {
            let rows = stmt.query_map([], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?, r.get::<_, Option<String>>(3)?))
            });
            if let Ok(rows) = rows {
                for (disk_id, model, serial, wwn) in rows.flatten() {
                    if kernel_of_disk.contains_key(&disk_id) || model.trim().is_empty() {
                        continue;
                    }
                    let model = model.trim().to_string();
                    out.insert_missing(&disk_id, &model);
                    if let Some(wwn) = wwn.filter(|w| !w.is_empty()) {
                        out.insert_missing(&wwn, &model);
                        out.insert_missing(&format!("wwn-{wwn}"), &model);
                    }
                    if serial.len() >= 6 {
                        out.insert_missing(&serial, &model);
                        out.serials.push((serial, model, false));
                    }
                }
            }
        }
        let mut arrays: HashMap<String, String> = HashMap::new();
        if let Ok(mut stmt) = conn.prepare("SELECT array_id, name FROM nas_elastic_arrays") {
            if let Ok(rows) = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))) {
                for (id, name) in rows.flatten() {
                    out.insert(&id, &name);
                    out.keep.insert(name.clone());
                    arrays.insert(id, name);
                }
            }
        }
        for table in ["nas_shares", "nas_targets"] {
            if let Ok(mut stmt) = conn.prepare(&format!("SELECT name FROM {table}")) {
                if let Ok(rows) = stmt.query_map([], |r| r.get::<_, String>(0)) {
                    out.keep.extend(rows.flatten());
                }
            }
        }
        if let Ok(mut stmt) = conn.prepare("SELECT array_id, disk_id, expected_uuid FROM nas_elastic_disks") {
            if let Ok(rows) = stmt.query_map([], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?))
            }) {
                for (array_id, disk_id, uuid) in rows.flatten() {
                    match kernel_of_disk.get(&disk_id) {
                        Some(kernel) => out.insert_device(&uuid, kernel),
                        None => {
                            if let Some(shown) = out.names.get(&disk_id).cloned().or_else(|| arrays.get(&array_id).cloned()) {
                                out.insert(&uuid, &shown);
                            }
                        }
                    }
                }
            }
        }
        // A leaf zpool names by its GUID is a disk zpool cannot find. Its
        // remembered kernel name may already belong to the disk replacing it
        // (`zpool replace tank sdk /dev/sdk`, critic wave 9a round 3), so:
        // - with the by-id link it was last seen under, that very disk - its
        //   live kernel name, or its model once gone (wave 11 round 2);
        // - with a kernel name only, the model of the ONE gone disk last seen
        //   under that name; with none or several, the remembered name (a
        //   model picked among several would be a guess).
        for (guid, name, link) in super::pools::named_leaf_guids() {
            let by_link = link.as_deref().and_then(|link| out.lookup(split_partition(link).0)).map(|(named, _)| named);
            let shown = by_link.unwrap_or_else(|| match gone_by_name.get(&name).map(Vec::as_slice) {
                Some([model]) => model.clone(),
                _ => name.clone(),
            });
            out.insert(&guid, &shown);
        }
        out
    }

    fn key(id: &str) -> String {
        if uuid_re().is_match(id) || is_hex(id) || id.contains('-') && is_hex(&id.replace('-', "")) {
            id.to_ascii_lowercase()
        } else {
            id.to_string()
        }
    }

    /// `id` reads as `name` in every line scrubbed with this set.
    pub fn insert(&mut self, id: &str, name: &str) {
        if !id.is_empty() && !name.is_empty() {
            self.names.insert(Self::key(id), name.to_string());
        }
    }

    /// `id` reads as the kernel device `name` (`sdb`).
    pub fn insert_device(&mut self, id: &str, name: &str) {
        if !id.is_empty() && !name.is_empty() {
            self.names.insert(Self::key(id), name.to_string());
            self.devices.insert(Self::key(id));
        }
    }

    /// `name` is a name a person chose: it is never hidden.
    pub fn keep_name(&mut self, name: &str) {
        if !name.is_empty() {
            self.keep.insert(name.to_string());
        }
    }

    /// `pool` is a pool's name: kept, and the head of a dataset path.
    pub fn keep_pool(&mut self, pool: &str) {
        if !pool.is_empty() {
            self.keep.insert(pool.to_string());
            self.pools.insert(pool.to_string());
        }
    }

    fn insert_missing(&mut self, id: &str, name: &str) {
        if !id.is_empty() && !name.is_empty() {
            self.names.entry(Self::key(id)).or_insert_with(|| name.to_string());
        }
    }

    /// The name of an id, and whether it is a kernel device name. A by-id
    /// name not known as such is matched by the serial it ends in.
    fn lookup(&self, id: &str) -> Option<(String, bool)> {
        if let Some(name) = self.names.get(&Self::key(id)) {
            return Some((name.clone(), self.devices.contains(&Self::key(id))));
        }
        self.serials
            .iter()
            .find(|(serial, _, _)| id.ends_with(&format!("_{serial}")))
            .map(|(_, name, device)| (name.clone(), *device))
    }

    /// A disk (or partition) id as the kernel names its device: `sdb`,
    /// `nvme0n1p1` - or the model of a gone disk, or what the link on this
    /// node resolves to. `None` when nothing names it.
    fn device_name(&self, base: &str, dirs: &[&str], resolve: Resolve<'_>) -> Option<String> {
        let (disk, part) = split_partition(base);
        let known = self.lookup(disk).map(|n| (n, part)).or_else(|| self.lookup(base).map(|n| (n, None)));
        if let Some(((name, device), part)) = known {
            return Some(match part.filter(|_| device) {
                Some(part) => partition_name(&name, part),
                None => name,
            });
        }
        dirs.iter().find_map(|dir| resolve(&format!("{dir}/{base}"))).map(|real| {
            real.strip_prefix("/dev/").map(str::to_string).unwrap_or(real)
        })
    }

    /// A by-id / by-path / by-uuid path as the kernel names its device.
    fn device_path(&self, kind: &str, base: &str, resolve: Resolve<'_>) -> String {
        let dir = format!("/dev/disk/by-{kind}");
        let known_device = |id: &str| self.lookup(split_partition(id).0).is_some_and(|(_, device)| device);
        match self.device_name(base, &[dir.as_str()], resolve) {
            Some(name) if known_device(base) || !self.lookup(split_partition(base).0).is_some() => format!("/dev/{name}"),
            // A gone disk: its model, which is no device path.
            Some(model) => model,
            // A filesystem label is a name somebody chose, not an id.
            None if kind == "label" => format!("{dir}/{base}"),
            None => format!("{dir}/{HIDDEN}"),
        }
    }

    /// `line` with every id named or hidden. See the file comment.
    pub fn scrub(&self, line: &str) -> String {
        self.scrub_with(line, &|path: &str| {
            std::fs::canonicalize(path)
                .ok()
                .map(|p| p.display().to_string())
                .filter(|p| p.starts_with("/dev/") && !p.starts_with("/dev/disk/"))
        })
    }

    /// `scrub` with the link resolution injected, for tests.
    fn scrub_with(&self, line: &str, resolve: Resolve<'_>) -> String {
        let by_path = by_path_re().replace_all(line, |c: &regex::Captures<'_>| self.device_path(&c[1], &c[2], resolve));
        let uuids = uuid_re().replace_all(&by_path, |c: &regex::Captures<'_>| {
            self.lookup(&c[0])
                .map(|(name, _)| name)
                .or_else(|| self.device_name(&c[0], LINK_DIRS, resolve))
                .unwrap_or_else(|| HIDDEN.to_string())
        });
        let mut out = String::with_capacity(uuids.len());
        let mut token = String::new();
        for ch in uuids.chars() {
            if ch.is_whitespace() || DELIMITERS.contains(&ch) {
                self.push_token(&mut out, &token, resolve);
                token.clear();
                out.push(ch);
            } else {
                token.push(ch);
            }
        }
        self.push_token(&mut out, &token, resolve);
        out
    }

    /// One token, judged path segment by path segment
    /// (`…/wwn-0x5…/part1`); trailing sentence punctuation stays.
    fn push_token(&self, out: &mut String, token: &str, resolve: Resolve<'_>) {
        if token.is_empty() {
            return;
        }
        if self.keep.contains(token) {
            out.push_str(token);
            return;
        }
        // A dataset path of a pool this node knows (`tank/usb-backup_2024`,
        // `tank/vm@auto-1`): every segment after the pool is a name a person
        // chose - unless it is a strong id shape, which no one types as a
        // dataset name.
        // The head ends at the first `/`, `@` or `#`: `tank@<snapshot>` at
        // the pool root is a pool path too (wave 11 round 3).
        if let Some(at) = token.find(['/', '@', '#']) {
            let (pool, rest) = (&token[..at], &token[at..]);
            if self.pools.contains(pool) {
                out.push_str(pool);
                let rest = rest.strip_prefix('/').map(|r| (r, true)).unwrap_or((rest, false));
                for (i, segment) in rest.0.split('/').enumerate() {
                    if i > 0 || rest.1 {
                        out.push('/');
                    }
                    let bare = segment.trim_end_matches(['.', '!', '?']);
                    let tail = &segment[bare.len()..];
                    // A snapshot (`@`) or bookmark (`#`) name is judged on
                    // its own (wave 11 round 2): `vm@<GUID>` hides the GUID.
                    for piece in bare.split_inclusive(['@', '#']) {
                        let (name, mark) = match piece.strip_suffix(['@', '#']) {
                            Some(name) => (name, &piece[name.len()..]),
                            None => (piece, ""),
                        };
                        if is_strong_id_token(name) && !self.keep.contains(name) {
                            out.push_str(&self.lookup(name).map(|(named, _)| named).unwrap_or_else(|| HIDDEN.to_string()));
                        } else {
                            out.push_str(name);
                        }
                        out.push_str(mark);
                    }
                    out.push_str(tail);
                }
                return;
            }
        }
        for (i, segment) in token.split('/').enumerate() {
            if i > 0 {
                out.push('/');
            }
            let bare = segment.trim_end_matches(['.', '!', '?']);
            let tail = &segment[bare.len()..];
            if bare.is_empty() || self.keep.contains(bare) || bare == HIDDEN {
                out.push_str(segment);
                continue;
            }
            let named = self.lookup(bare).map(|(name, _)| name).or_else(|| {
                link_candidate(bare).then(|| self.device_name(bare, LINK_DIRS, resolve)).flatten()
            });
            match named {
                Some(name) => {
                    out.push_str(&name);
                    out.push_str(tail);
                }
                None if is_id_token(bare) => {
                    out.push_str(HIDDEN);
                    out.push_str(tail);
                }
                None => out.push_str(segment),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names() -> LogNames {
        let mut n = LogNames::default();
        n.insert_device("wwn-0x5000c500a1b2c3d4", "sdb");
        n.insert_device("0x5000c500a1b2c3d4", "sdb");
        n.insert_device("ata-WDC_WD40EFRX-68N32N0_WD-WCC7K1234567", "sdb");
        n.insert_device("WD-WCC7K1234567", "sdb");
        n.serials.push(("WD-WCC7K1234567".into(), "sdb".into(), true));
        n.insert_device("nvme-Samsung_SSD_980_S64ANJ0R123456", "nvme0n1");
        n.insert("0191f2c0-7a3b-7c11-9d2e-1234567890ab", "media");
        n.keep_name("ata-archive");
        n
    }

    const NO_LINKS: Resolve<'static> = &|_| None;

    const H: &str = HIDDEN;

    /// Critic wave 9a round 3: only a POOL heads a kept dataset path; an
    /// array, share or target name at the head of a path keeps nothing
    /// behind it, and a strong id shape inside a pool's path is still named
    /// or hidden.
    #[test]
    fn only_a_pool_heads_a_kept_path_and_strong_ids_inside_it_go() {
        let mut n = names();
        n.keep_pool("tank");
        n.keep_name("media");
        n.insert("12156453278383891134", "sdk");
        for (line, want) in [
            ("dataset tank/usb-backup_2024/sn-A1B2C3D4E5 ok", "dataset tank/usb-backup_2024/sn-A1B2C3D4E5 ok".to_string()),
            ("tank/vm/0123456789abcdef0123456789abcdef", format!("tank/vm/{H}")),
            ("tank/wwn-0x5000c500ffffffff00.", format!("tank/{H}.")),
            ("tank/12156453278383891134/x", "tank/sdk/x".to_string()),
            ("tank/2024/1234567890123456", "tank/2024/1234567890123456".to_string()),
            // Wave 11 round 2: a snapshot or bookmark name after `@` / `#`.
            ("tank/vm@12345678901234567890", format!("tank/vm@{H}")),
            ("tank/vm@0123456789abcdef0123456789abcdef.", format!("tank/vm@{H}.")),
            ("tank/vm#12156453278383891134", "tank/vm#sdk".to_string()),
            ("tank/vm@auto-2026-09-26_0200", "tank/vm@auto-2026-09-26_0200".to_string()),
            // Wave 11 round 3: a snapshot of the pool's root dataset.
            ("tank@12345678901234567890", format!("tank@{H}")),
            ("tank#12156453278383891134 kept", "tank#sdk kept".to_string()),
            ("tank@auto-2026-09-26", "tank@auto-2026-09-26".to_string()),
            // An array or share name at the head of a path is no pool.
            ("media/ata-WDC_WD40EFRX-68N32N0_WD-WCC7K7654321", format!("media/{H}")),
            ("media/sn-A1B2C3D4E5", format!("media/{H}")),
            ("media stays", "media stays".to_string()),
        ] {
            assert_eq!(n.scrub_with(line, NO_LINKS), want, "{line}");
        }
    }
}
