// =============================================================================
// File: update.rs - `tentaflow update`: fetch a newer release and swap it in
// =============================================================================
//
// The updater is ours rather than a generic one because the thing being updated
// is not a single binary: an installation is a version directory (binary, the
// bundled native libraries, the unit template) behind a `current` symlink, and
// only a whole-directory swap keeps those consistent. Replacing just the
// executable leaves it next to the previous release's `libwhisper_tf.so`, which
// fails at `dlopen` time - after the service was already stopped.
//
// Everything here mirrors install.sh and install.ps1 on purpose: same asset
// names, same layout, same swap of `current`. They must stay in step; when one
// changes, the others are part of that change.

use std::path::{Path, PathBuf};

use anyhow::{anyhow, bail, Context, Result};
use sha2::{Digest, Sha256};

use crate::receipt::InstallReceipt;

const API: &str = "https://api.github.com";
const USER_AGENT: &str = concat!("tentaflow/", env!("CARGO_PKG_VERSION"));

/// Release archives are .tar.gz on Linux and macOS and .zip on Windows, where
/// the system ships an unzip and no tar that would keep the file layout.
const ARCHIVE_EXT: &str = if cfg!(windows) { "zip" } else { "tar.gz" };

/// What to run for elevated rights: the prefix and the service belong to the
/// system on every platform.
const ELEVATE_HINT: &str = if cfg!(windows) {
    "run this in a terminal started as Administrator"
} else {
    "run this under sudo"
};

/// The installer to fall back to when this binary has no receipt.
fn installer_command() -> String {
    let (owner, name) = repo();
    if cfg!(windows) {
        format!("irm https://raw.githubusercontent.com/{owner}/{name}/main/scripts/install/install.ps1 | iex")
    } else {
        format!("curl -fsSL https://raw.githubusercontent.com/{owner}/{name}/main/scripts/install/install.sh | sh")
    }
}

/// The release asset for an installation. The name carries the GPU backend for
/// `full`, because there is one build per backend and they are not
/// interchangeable: a CUDA binary will not start without the NVIDIA runtime, and
/// a Vulkan one leaves an NVIDIA card idle. `slim` has no engines, so it has no
/// variant.
fn asset_name(tag: &str, target: &str, edition: &str, variant: &str) -> String {
    if edition == "slim" {
        format!("tentaflow-{tag}-{target}-slim.{ARCHIVE_EXT}")
    } else {
        format!("tentaflow-{tag}-{target}-{edition}-{variant}.{ARCHIVE_EXT}")
    }
}

fn repo() -> (String, String) {
    (
        std::env::var("TENTAFLOW_REPO_OWNER").unwrap_or_else(|_| "Slyb00ts".to_string()),
        std::env::var("TENTAFLOW_REPO_NAME").unwrap_or_else(|_| "TentaFlow".to_string()),
    )
}

/// A release tag split into numeric parts and a pre-release tail, which is all
/// the ordering we need: `0.0.3-alpha` > `0.0.2-alpha` > `0.0.2`… no. A tagged
/// pre-release sorts BELOW the same version without one, per semver, and every
/// tag so far carries `-alpha`, so getting this backwards would offer a
/// downgrade as an update.
#[derive(Debug)]
struct Version {
    nums: Vec<u64>,
    pre: Option<String>,
}

impl Version {
    fn parse(raw: &str) -> Version {
        let raw = raw.trim().trim_start_matches('v');
        let (core, pre) = match raw.split_once(['-', '+']) {
            Some((c, p)) => (c, Some(p.to_string())),
            None => (raw, None),
        };
        Version {
            nums: core.split('.').map(|p| p.parse().unwrap_or(0)).collect(),
            pre,
        }
    }
}

// Equality follows the ordering, not the field layout: `1.2` and `1.2.0` are the
// same release, and a derived PartialEq would call them different.
impl PartialEq for Version {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other) == std::cmp::Ordering::Equal
    }
}

impl Eq for Version {}

impl PartialOrd for Version {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for Version {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        use std::cmp::Ordering;
        let len = self.nums.len().max(other.nums.len());
        for i in 0..len {
            let a = self.nums.get(i).copied().unwrap_or(0);
            let b = other.nums.get(i).copied().unwrap_or(0);
            match a.cmp(&b) {
                Ordering::Equal => {}
                other => return other,
            }
        }
        match (&self.pre, &other.pre) {
            (None, None) => Ordering::Equal,
            (None, Some(_)) => Ordering::Greater,
            (Some(_), None) => Ordering::Less,
            (Some(a), Some(b)) => a.cmp(b),
        }
    }
}

fn http() -> Result<reqwest::blocking::Client> {
    reqwest::blocking::Client::builder()
        .user_agent(USER_AGENT)
        .timeout(std::time::Duration::from_secs(600))
        .build()
        .context("budowa klienta HTTP")
}

/// Newest release tag on GitHub. Reads `/releases`, not `/releases/latest`:
/// the latter omits pre-releases, and every tag published so far is one.
fn latest_tag(client: &reqwest::blocking::Client) -> Result<String> {
    let (owner, name) = repo();
    let url = format!("{API}/repos/{owner}/{name}/releases?per_page=20");
    let mut req = client.get(&url);
    if let Ok(token) = std::env::var("TENTAFLOW_GITHUB_TOKEN") {
        req = req.bearer_auth(token);
    }
    let resp = req.send().with_context(|| format!("GET {url}"))?;

    if resp.status() == reqwest::StatusCode::FORBIDDEN
        || resp.status() == reqwest::StatusCode::TOO_MANY_REQUESTS
    {
        bail!(
            "GitHub refused the request ({}). The unauthenticated limit is 60 requests/h per IP - \
             set TENTAFLOW_GITHUB_TOKEN or try later.",
            resp.status()
        );
    }
    if !resp.status().is_success() {
        bail!("the GitHub API returned {}", resp.status());
    }

    let releases: Vec<serde_json::Value> = resp.json().context("parsing the GitHub response")?;
    releases
        .iter()
        .filter(|r| !r["draft"].as_bool().unwrap_or(false))
        .filter_map(|r| r["tag_name"].as_str())
        .max_by(|a, b| Version::parse(a).cmp(&Version::parse(b)))
        .map(|s| s.to_string())
        .ok_or_else(|| anyhow!("the repository has no published releases"))
}

fn download(client: &reqwest::blocking::Client, url: &str, dest: &Path) -> Result<()> {
    let mut resp = client
        .get(url)
        .send()
        .with_context(|| format!("downloading {url}"))?;
    if !resp.status().is_success() {
        bail!("downloading {url} returned {}", resp.status());
    }
    let mut file =
        std::fs::File::create(dest).with_context(|| format!("writing {}", dest.display()))?;
    std::io::copy(&mut resp, &mut file)?;
    Ok(())
}

fn sha256_of(path: &Path) -> Result<String> {
    use std::io::Read;
    let mut file = std::fs::File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 1 << 20];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hex_lower(&hasher.finalize()))
}

fn hex_lower(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Unpacks the archive and returns its single top-level directory.
fn unpack(archive: &Path, into: &Path) -> Result<PathBuf> {
    extract(archive, into).with_context(|| format!("unpacking {}", archive.display()))?;
    release_dir(into)
}

/// What the files of a release archive take on disk once unpacked.
#[cfg(unix)]
fn unpacked_bytes(archive: &Path) -> Result<u64> {
    let decoder = flate2::read::GzDecoder::new(std::fs::File::open(archive)?);
    let mut total = 0;
    for entry in tar::Archive::new(decoder).entries()? {
        total += entry?.size();
    }
    Ok(total)
}

#[cfg(windows)]
fn unpacked_bytes(archive: &Path) -> Result<u64> {
    let mut zip = zip::ZipArchive::new(std::fs::File::open(archive)?)?;
    let mut total = 0;
    for index in 0..zip.len() {
        total += zip.by_index(index)?.size();
    }
    Ok(total)
}

/// Refuses a release that would fill the disk: the service that still runs
/// writes its databases to the same one.
fn check_room(unpacked: u64, prefix: &Path, free: Option<u64>) -> Result<()> {
    use tentaflow_core::upgrade::{backup::SPARE_BYTES, human_bytes};
    let needed = unpacked + SPARE_BYTES;
    match free {
        Some(free) if free < needed => bail!(
            "Not enough free disk space to unpack the new version: it needs {} and {} is free on \
             the disk of {}. Nothing was changed; free up space and run the update again.",
            human_bytes(needed),
            human_bytes(free),
            prefix.display()
        ),
        _ => Ok(()),
    }
}

/// The updater's own directory in the prefix, gone however the update ends.
struct Scratch(PathBuf);

impl Drop for Scratch {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.0).ok();
    }
}

/// Removes a new version that an update stopped before switching to; one that
/// `current` names, or that an unfinished update still needs, stays.
fn remove_if_unused(receipt: &InstallReceipt, version_dir: &Path) {
    use tentaflow_core::upgrade::journal::Journal;
    let settled = matches!(Journal::load(&receipt.home), Ok(journal)
        if journal.as_ref().is_none_or(Journal::finished));
    if settled && current_version_dir(receipt) != version_dir {
        std::fs::remove_dir_all(version_dir).ok();
    }
}

#[cfg(unix)]
fn extract(archive: &Path, into: &Path) -> Result<()> {
    let decoder = flate2::read::GzDecoder::new(std::fs::File::open(archive)?);
    tar::Archive::new(decoder).unpack(into)?;
    Ok(())
}

#[cfg(windows)]
fn extract(archive: &Path, into: &Path) -> Result<()> {
    // ZipArchive::extract refuses entries that would land outside `into`.
    zip::ZipArchive::new(std::fs::File::open(archive)?)?.extract(into)?;
    Ok(())
}

/// The single `tentaflow-*` directory a release archive unpacks to.
fn release_dir(into: &Path) -> Result<PathBuf> {
    for entry in std::fs::read_dir(into)? {
        let entry = entry?;
        if entry.file_type()?.is_dir()
            && entry
                .file_name()
                .to_string_lossy()
                .starts_with("tentaflow-")
        {
            return Ok(entry.path());
        }
    }
    bail!("the archive has an unexpected structure - no tentaflow-* directory")
}

/// Starts the program of `version_dir` only to say its version.
#[cfg(unix)]
fn runs_here(version_dir: &Path) -> Result<()> {
    let binary = version_dir.join("tentaflow");
    let said = std::process::Command::new(&binary)
        .arg("--version")
        .stdin(std::process::Stdio::null())
        .output()
        .with_context(|| format!("starting {}", binary.display()))?;
    if !said.status.success() {
        bail!(
            "{} --version ended with {}: {}",
            binary.display(),
            said.status,
            String::from_utf8_lossy(&said.stderr).trim()
        );
    }
    Ok(())
}

/// Points `<prefix>/current` at `target` without ever unlinking it: a reader
/// that opens the path mid-update sees the old version or the new one, never a
/// missing symlink.
#[cfg(unix)]
fn swap_current(prefix: &Path, target: &Path) -> Result<()> {
    let staged = prefix.join("current.new");
    let _ = std::fs::remove_file(&staged);
    std::os::unix::fs::symlink(target, &staged)
        .with_context(|| format!("symlink {}", staged.display()))?;
    std::fs::rename(&staged, prefix.join("current")).context("swapping the current symlink")?;
    // On disk before the service starts: after a power cut `current` must name
    // the version the databases belong to, also when they are on another disk.
    tentaflow_core::upgrade::sync_dir(prefix);
    Ok(())
}

/// Points `<prefix>\current` at `target`. install.ps1 makes `current` an NTFS
/// junction, and Windows cannot rename one directory entry over another, so
/// the new junction goes in beside the old one and the two are exchanged by
/// two renames; the second failing puts the old one back. The service is
/// stopped for the swap, so the moment without a `current` has no reader.
#[cfg(windows)]
fn swap_current(prefix: &Path, target: &Path) -> Result<()> {
    let current = prefix.join("current");
    let staged = prefix.join("current.new");
    let retired = prefix.join("current.old");
    for stale in [&staged, &retired] {
        if std::fs::symlink_metadata(stale).is_ok() {
            std::fs::remove_dir(stale).with_context(|| format!("removing {}", stale.display()))?;
        }
    }
    junction::create(target, &staged).with_context(|| format!("junction {}", staged.display()))?;
    let had_current = std::fs::symlink_metadata(&current).is_ok();
    if had_current {
        std::fs::rename(&current, &retired).context("moving the current junction aside")?;
    }
    if let Err(err) = std::fs::rename(&staged, &current) {
        if had_current {
            let _ = std::fs::rename(&retired, &current);
        }
        return Err(anyhow!(err).context("putting the new current junction in place"));
    }
    if had_current {
        // remove_dir on a junction deletes the link, never what it points at.
        std::fs::remove_dir(&retired).context("removing the old current junction")?;
    }
    Ok(())
}

/// The GStreamer runtime a `full` archive links, as its `gstreamer.json` names
/// it (written by stage-windows.py, read by install.ps1 too).
#[cfg(windows)]
#[derive(serde::Deserialize)]
struct GstreamerSpec {
    version: String,
    url: String,
    sha256: String,
}

/// Within 1.x the GStreamer ABI only grows, so the minor a build linked
/// against, or a newer one, runs it.
#[cfg(windows)]
fn gstreamer_satisfies(installed: &str, wanted: &str) -> bool {
    let major_minor = |v: &str| -> Option<(u32, u32)> {
        let mut parts = v.trim().split('.');
        Some((parts.next()?.parse().ok()?, parts.next()?.parse().ok()?))
    };
    match (major_minor(installed), major_minor(wanted)) {
        (Some((have_major, have_minor)), Some((want_major, want_minor))) => {
            have_major == want_major && have_minor >= want_minor
        }
        _ => false,
    }
}

/// The uninstall entry of the GStreamer MSVC x86_64 installer (Inno Setup
/// AppId). It records where the runtime really is - an upgrade keeps the
/// directory of the installation it replaces, whatever /DIR asks for - and
/// which version it is.
#[cfg(windows)]
const GSTREAMER_UNINSTALL_KEY: &str = r"HKLM\SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\c20a66dc-b249-4e6d-a68a-d0f836b2b3cf_is1";

/// The machine-wide GStreamer runtime: its directory and version, when its
/// installer registered one whose files are still there. reg.exe prints the
/// value names as stored, so the parsing does not depend on the UI language.
#[cfg(windows)]
fn installed_gstreamer() -> Option<(PathBuf, String)> {
    let out = std::process::Command::new("reg.exe")
        .args(["query", GSTREAMER_UNINSTALL_KEY])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let value = |name: &str| {
        text.lines().find_map(|line| {
            let rest = line.trim().strip_prefix(name)?.trim_start();
            Some(rest.strip_prefix("REG_SZ")?.trim().to_string())
        })
    };
    let root = PathBuf::from(value("InstallLocation")?.trim_end_matches('\\'));
    root.join(r"bin\gstreamer-1.0-0.dll")
        .is_file()
        .then(|| (root, value("DisplayVersion").unwrap_or_default()))
}

/// A new release may link a newer GStreamer than the machine has, and the
/// service would then fail to load its DLLs after the swap. The runtime is
/// installed the way install.ps1 installs it: verified against the archive's
/// checksum, machine-wide into the directory it already has, so the PATH the
/// installer gave the service still finds it. Runs with the service stopped -
/// the installer cannot replace DLLs a running server holds open.
#[cfg(windows)]
fn ensure_gstreamer(client: &reqwest::blocking::Client, release: &Path, work: &Path) -> Result<()> {
    use std::os::windows::process::CommandExt;

    let spec_path = release.join("gstreamer.json");
    if !spec_path.is_file() {
        return Ok(());
    }
    let spec: GstreamerSpec = serde_json::from_str(&std::fs::read_to_string(&spec_path)?)
        .with_context(|| format!("reading {}", spec_path.display()))?;
    let installed = installed_gstreamer();
    if let Some((_, version)) = &installed {
        if gstreamer_satisfies(version, &spec.version) {
            return Ok(());
        }
    }
    let root = installed.map(|(root, _)| root).unwrap_or_else(|| {
        PathBuf::from(
            std::env::var_os("ProgramFiles").unwrap_or_else(|| r"C:\Program Files".into()),
        )
        .join(r"gstreamer\1.0\msvc_x86_64")
    });

    println!("Installing the GStreamer {} runtime", spec.version);
    let setup = work.join(format!("gstreamer-{}.exe", spec.version));
    let setup_log = work.join(format!("gstreamer-{}.log", spec.version));
    download(client, &spec.url, &setup)?;
    let actual = sha256_of(&setup)?;
    if actual != spec.sha256.to_lowercase() {
        bail!(
            "GStreamer installer checksum mismatch (expected {}, got {actual})",
            spec.sha256
        );
    }
    // raw_arg: Inno Setup wants the quotes of /DIR="..." and /TASKS="" as
    // written, which argument escaping would mangle.
    let status = std::process::Command::new(&setup)
        .args([
            "/VERYSILENT",
            "/SUPPRESSMSGBOXES",
            "/NORESTART",
            "/ALLUSERS",
            "/TYPE=runtime",
        ])
        .raw_arg(format!("/DIR=\"{}\"", root.display()))
        .raw_arg("/TASKS=\"\"")
        .raw_arg(format!("/LOG=\"{}\"", setup_log.display()))
        .status()
        .context("running the GStreamer installer")?;
    if !status.success() {
        bail!("the GStreamer installer failed ({status})");
    }
    match installed_gstreamer() {
        Some((root, version)) if gstreamer_satisfies(&version, &spec.version) => {
            println!(
                "GStreamer {version} runtime installed in {}",
                root.display()
            );
            Ok(())
        }
        _ => bail!(
            "GStreamer {} is not installed after its installer finished (log: {})",
            spec.version,
            setup_log.display()
        ),
    }
}

/// Keeps the running version and the one before it - enough to roll back by
/// hand - and removes the rest.
fn prune_versions(prefix: &Path, keep: &[&str]) {
    let dir = prefix.join("versions");
    let Ok(entries) = std::fs::read_dir(&dir) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        if keep.contains(&name.as_str()) {
            continue;
        }
        if let Err(err) = std::fs::remove_dir_all(entry.path()) {
            eprintln!("could not remove the old version {name}: {err}");
        }
    }
}

/// `tentaflow update`. `file` installs a release archive from disk instead of
/// downloading one (its `.sha256` must lie beside it); `recover` completes an
/// update that was cut off.
pub fn run(check_only: bool, force: bool, file: Option<&Path>, recover: bool) -> Result<()> {
    if recover {
        return recover_interrupted();
    }
    let current = installed_version(InstallReceipt::load().as_ref());
    let client = http()?;

    let tag = match file {
        Some(archive) => release_tag_of(archive, &load_receipt()?)?,
        None => latest_tag(&client)?,
    };
    let latest = Version::parse(&tag);
    let newer = latest > Version::parse(&current);

    println!("Installed: {current}");
    match file {
        Some(_) => println!("Archive:   {tag}"),
        None => println!("Newest:    {tag}"),
    }

    if check_only {
        println!(
            "{}",
            if newer {
                "A newer version is available - run: tentaflow update"
            } else {
                "You are on the newest version."
            }
        );
        return Ok(());
    }
    if !newer && !force {
        println!(
            "{}",
            match file {
                Some(_) => "The archive is not newer than the installed version - add --force to install it anyway.",
                None => "You are on the newest version.",
            }
        );
        return Ok(());
    }

    // Everything below rewrites an installation, so it needs one: a repo build
    // or a hand-unpacked tarball has no prefix to swap and no edition to pick
    // an asset with, and guessing either would install the wrong artifact.
    let receipt = record_finished_update(load_receipt()?)?;

    let asset = asset_name(&tag, &receipt.target, &receipt.edition, &receipt.variant);
    let (owner, name) = repo();
    let base = format!("https://github.com/{owner}/{name}/releases/download/{tag}/{asset}");

    let scratch = Scratch(receipt.prefix.join(".update"));
    let work = scratch.0.clone();
    if work.exists() {
        std::fs::remove_dir_all(&work).ok();
    }
    std::fs::create_dir_all(&work).with_context(|| {
        format!(
            "no write access to {} - {ELEVATE_HINT}",
            receipt.prefix.display()
        )
    })?;

    // A release without its checksum is not installed. `curl | sh` already
    // trusts the network once; an unverified swap would extend that trust to
    // every later update, silently. An archive from disk is held to the same
    // rule: its `.sha256` lies beside it.
    let (archive, sums) = match file {
        Some(path) => {
            let sums = sidecar_sha256(path);
            if !sums.is_file() {
                bail!(
                    "{} has no {} beside it - an archive is installed only with its checksum",
                    path.display(),
                    sums.display()
                );
            }
            println!("Using {}", path.display());
            (path.to_path_buf(), sums)
        }
        None => {
            let archive = work.join(&asset);
            println!("Downloading {asset}");
            download(&client, &base, &archive)?;
            let sums = work.join(format!("{asset}.sha256"));
            download(&client, &format!("{base}.sha256"), &sums)
                .context("the release has no .sha256 file - aborting")?;
            (archive, sums)
        }
    };
    verify_checksum(&archive, &sums)?;
    println!("Checksum OK");

    check_room(
        unpacked_bytes(&archive).with_context(|| format!("reading {}", archive.display()))?,
        &receipt.prefix,
        tentaflow_core::upgrade::backup::free_bytes(&receipt.prefix),
    )?;
    let unpacked = unpack(&archive, &work)?;
    let new_version = tag.trim_start_matches('v').to_string();
    let version_dir = receipt.prefix.join("versions").join(&new_version);
    if version_dir.exists() {
        // On Windows the running tentaflow.exe keeps its own version directory
        // open, so `--force` on the installed version cannot replace it.
        std::fs::remove_dir_all(&version_dir).with_context(|| {
            format!(
                "removing {} - to reinstall the version this binary runs from, run the installer: {}",
                version_dir.display(),
                installer_command()
            )
        })?;
    }
    std::fs::create_dir_all(version_dir.parent().unwrap())?;
    std::fs::rename(&unpacked, &version_dir)
        .with_context(|| format!("moving {} -> {}", unpacked.display(), version_dir.display()))?;

    // A release this computer cannot run (a library or an instruction it does
    // not have) is refused while the old version still works. On Windows it may
    // need the GStreamer that is installed only once the service is stopped.
    #[cfg(unix)]
    if let Err(err) = runs_here(&version_dir) {
        std::fs::remove_dir_all(&version_dir).ok();
        return Err(err.context(format!(
            "{new_version} does not run on this computer; nothing was changed"
        )));
    }

    // From here on the update copies the databases first, checks the new
    // version once it runs, and goes back when it does not come up or loses
    // something; the service is stopped only now that the new tree is complete
    // on disk, so a failed download never costs downtime.
    let plan = upgrade_plan(&receipt, &version_dir, &new_version)?;
    let mut host = ServiceHost {
        prefix: receipt.prefix.clone(),
        probe: crate::service::health_probe_url(Some(&receipt)),
        #[cfg(windows)]
        gstreamer: Some((client.clone(), version_dir.clone(), work.clone())),
    };
    let outcome = tentaflow_core::upgrade::apply::run(
        &plan,
        &mut host,
        &tentaflow_core::upgrade::backup::free_bytes,
    )
    .inspect_err(|_| remove_if_unused(&receipt, &version_dir))?;

    match outcome {
        tentaflow_core::upgrade::apply::Outcome::Updated { checked_by_server } => {
            prune_versions(
                &receipt.prefix,
                &[new_version.as_str(), &dir_name(&plan.from_dir)],
            );
            InstallReceipt {
                version: new_version.clone(),
                ..receipt.clone()
            }
            .write(&receipt_path(&receipt))?;
            println!("Updated: {} -> {new_version}", plan.from_version);
            if !checked_by_server {
                println!(
                    "NOTE: the inventory was read from the database, because {} takes none of its \
                     own, so flows got the structural check only.",
                    plan.from_version
                );
            }
            println!(
                "NOTE: mesh nodes must share a protocol version - an older and a newer binary \
                 reject each other's handshake. Update every node."
            );
            if !plan_was_running(&plan) {
                println!("The service was not running - start it with: tentaflow start");
            }
            Ok(())
        }
        tentaflow_core::upgrade::apply::Outcome::RolledBack {
            reason,
            differences,
            current_restored,
            old_version_healthy,
        } => {
            // The new version stays on disk for a look at what went wrong.
            prune_versions(
                &receipt.prefix,
                &[new_version.as_str(), &dir_name(&plan.from_dir)],
            );
            println!("The update to {new_version} was undone: {reason}.");
            for difference in &differences {
                println!("  - {difference}");
            }
            println!(
                "{} runs again with the databases from before the update{}.",
                plan.from_version,
                match old_version_healthy {
                    Some(true) => " and answers /health",
                    Some(false) => ", but it does not answer /health - see: tentaflow status",
                    None => "",
                }
            );
            if !current_restored {
                println!(
                    "`current` still points at {new_version}; the service starts {} in its place. \
                     Run `tentaflow update --recover` to point it back.",
                    plan.from_version
                );
            }
            bail!("the update to {new_version} was undone")
        }
    }
}

/// Compares the archive with the digest in its `.sha256` file (the first word,
/// as `sha256sum` writes it).
fn verify_checksum(archive: &Path, sums: &Path) -> Result<()> {
    let expected = std::fs::read_to_string(sums)
        .with_context(|| format!("reading {}", sums.display()))?
        .split_whitespace()
        .next()
        .unwrap_or_default()
        .to_lowercase();
    let actual = sha256_of(archive)?;
    if expected != actual {
        bail!("checksum mismatch (expected {expected}, got {actual}) - nothing was installed");
    }
    Ok(())
}

/// The receipt, or why `update` cannot work without one.
fn load_receipt() -> Result<InstallReceipt> {
    InstallReceipt::load().ok_or_else(|| {
        anyhow!(
            "No install-receipt.json - this binary did not come from the installer.\n   \
             Update with: {}",
            installer_command()
        )
    })
}

/// The release tag of an archive from disk, read from its name, which must be
/// the asset name of this installation: an archive of another platform,
/// edition or GPU variant is refused rather than installed.
fn release_tag_of(archive: &Path, receipt: &InstallReceipt) -> Result<String> {
    let name = archive
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_default();
    let probe = asset_name("TAG", &receipt.target, &receipt.edition, &receipt.variant);
    let (head, tail) = probe.split_once("TAG").expect("the probe names a tag");
    name.strip_prefix(head)
        .and_then(|rest| rest.strip_suffix(tail))
        .filter(|tag| !tag.is_empty())
        .map(str::to_string)
        .ok_or_else(|| {
            anyhow!(
                "{name} is not a release archive for this installation - expected a name like {}",
                asset_name(
                    "v<version>",
                    &receipt.target,
                    &receipt.edition,
                    &receipt.variant
                )
            )
        })
}

/// `<archive>.sha256`, the name release.yml gives the checksum file.
fn sidecar_sha256(archive: &Path) -> PathBuf {
    let mut name = archive.as_os_str().to_owned();
    name.push(".sha256");
    PathBuf::from(name)
}

/// The version directory `current` points at now.
fn current_version_dir(receipt: &InstallReceipt) -> PathBuf {
    let link = receipt.prefix.join("current");
    match std::fs::read_link(&link) {
        Ok(target) if target.is_absolute() => target,
        Ok(target) => receipt.prefix.join(target),
        Err(_) => receipt.prefix.join("versions").join(&receipt.version),
    }
}

/// The version this installation runs. The program at hand may be another one:
/// the first update from v0.6.0-beta is done by the new version, run from its
/// unpacked archive.
fn installed_version(receipt: Option<&InstallReceipt>) -> String {
    match receipt {
        Some(receipt) => dir_name(&current_version_dir(receipt)),
        None => env!("CARGO_PKG_VERSION").to_string(),
    }
}

/// Where this installation keeps what the update must protect: the data and
/// addon directories as the server resolves them (overrides included), the
/// sync ledger, and the main database.
fn upgrade_plan(
    receipt: &InstallReceipt,
    to_dir: &Path,
    to_version: &str,
) -> Result<tentaflow_core::upgrade::apply::Plan> {
    use tentaflow_core::paths;
    // The service runs with the home the installer gave it.
    std::env::set_var("TENTAFLOW_HOME", &receipt.home);
    paths::load_path_overrides(|_| None);
    let main_db = paths::database_path();
    if main_db.exists() {
        let settings =
            tentaflow_core::upgrade::backup::directory_overrides(&main_db).unwrap_or_default();
        paths::load_path_overrides(|key| settings.get(key).cloned());
    }
    Ok(tentaflow_core::upgrade::apply::Plan {
        home: receipt.home.clone(),
        prefix: receipt.prefix.clone(),
        from_version: receipt.version.clone(),
        from_dir: current_version_dir(receipt),
        to_version: to_version.to_string(),
        to_dir: to_dir.to_path_buf(),
        data: tentaflow_core::upgrade::backup::DataSet {
            data_dir: paths::data_dir(),
            addon_dir: paths::orgs_dir(),
            dirs: vec![paths::sync_dir()],
        },
        main_db,
        health_timeout: std::time::Duration::from_secs(300),
        inventory_timeout: std::time::Duration::from_secs(180),
        poll: std::time::Duration::from_secs(2),
    })
}

fn plan_was_running(plan: &tentaflow_core::upgrade::apply::Plan) -> bool {
    tentaflow_core::upgrade::journal::Journal::load(&plan.home)
        .ok()
        .flatten()
        .is_some_and(|j| j.was_running)
}

/// `tentaflow update --recover`: completes an update that was cut off, and
/// points `current` back after the service went back on its own.
fn recover_interrupted() -> Result<()> {
    let receipt = record_finished_update(load_receipt()?)?;
    let own_dir = current_version_dir(&receipt);
    let mut host = ServiceHost {
        prefix: receipt.prefix.clone(),
        probe: crate::service::health_probe_url(Some(&receipt)),
        #[cfg(windows)]
        gstreamer: None,
    };
    let said = tentaflow_core::upgrade::apply::recover(&receipt.home, &own_dir, &mut host)?;
    println!("{said}");
    if let Some(journal) = tentaflow_core::upgrade::journal::Journal::load(&receipt.home)? {
        if journal.phase == tentaflow_core::upgrade::journal::Phase::RolledBack
            && journal.current_restored
        {
            // The receipt names what runs.
            InstallReceipt {
                version: journal.from_version.clone(),
                ..receipt.clone()
            }
            .write(&receipt_path(&receipt))?;
        }
    }
    Ok(())
}

/// The receipt with the version of an update the new version finished itself,
/// after its updater was gone (`upgrade::server::finish_unattended`): only an
/// updater writes the receipt, and that one did not get to it.
fn record_finished_update(receipt: InstallReceipt) -> Result<InstallReceipt> {
    use tentaflow_core::upgrade::journal::{Journal, Phase};
    let Some(journal) = Journal::load(&receipt.home)? else {
        return Ok(receipt);
    };
    let runs_it = std::fs::canonicalize(current_version_dir(&receipt)).ok()
        == std::fs::canonicalize(&journal.to_dir).ok();
    if journal.phase != Phase::Done || receipt.version == journal.to_version || !runs_it {
        return Ok(receipt);
    }
    println!(
        "The update {} -> {} was finished by the new version itself; recording {} in the receipt",
        journal.from_version, journal.to_version, journal.to_version
    );
    let receipt = InstallReceipt {
        version: journal.to_version.clone(),
        ..receipt
    };
    receipt.write(&receipt_path(&receipt))?;
    Ok(receipt)
}

/// The name of a version directory, as `prune_versions` compares it.
fn dir_name(dir: &Path) -> String {
    dir.file_name()
        .map(|name| name.to_string_lossy().to_string())
        .unwrap_or_default()
}

/// Called by the server before it opens anything, when the update it belongs
/// to went back: the old version runs in its place. `current` is pointed back
/// when the service may write the prefix (a launchd daemon running as root);
/// the systemd unit may not, and `tentaflow update --recover` does it later.
pub fn run_old_version(
    home: &Path,
    from_dir: &Path,
    prefix: &Path,
    current_restored: bool,
) -> Result<()> {
    if !current_restored && swap_current(prefix, from_dir).is_ok() {
        tentaflow_core::upgrade::journal::mark_current_restored(home).ok();
    }
    let binary = from_dir.join(if cfg!(windows) {
        "tentaflow.exe"
    } else {
        "tentaflow"
    });
    eprintln!(
        "tentaflow: the update this version came with was undone; starting {}",
        binary.display()
    );
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        // `exec` keeps the process id, so the service manager goes on
        // supervising the same service.
        let err = std::process::Command::new(&binary)
            .args(std::env::args_os().skip(1))
            .exec();
        Err(anyhow!(err).context(format!("starting {}", binary.display())))
    }
    #[cfg(windows)]
    {
        // The Service Control Manager restarts a service that stopped with an
        // error, and the restart runs `current`.
        bail!(
            "the update was undone; the service restarts the old version from `current`{}",
            if current_restored || swap_current(prefix, from_dir).is_ok() {
                String::new()
            } else {
                " once `tentaflow update --recover` points it back".to_string()
            }
        )
    }
}

/// The service manager and the prefix, for `upgrade::apply`.
struct ServiceHost {
    prefix: PathBuf,
    probe: String,
    /// On Windows a new release may need a newer GStreamer, installed with the
    /// service stopped, before `current` points at it.
    #[cfg(windows)]
    gstreamer: Option<(reqwest::blocking::Client, PathBuf, PathBuf)>,
}

impl tentaflow_core::upgrade::apply::Host for ServiceHost {
    fn service_running(&mut self) -> bool {
        crate::service::is_active()
    }

    fn stop_service(&mut self) -> Result<()> {
        println!("Stopping the service");
        crate::service::stop()?;
        // The copy is taken once the process is gone, not when the manager
        // only accepted the request.
        for _ in 0..60 {
            if !crate::service::is_active() {
                return Ok(());
            }
            std::thread::sleep(std::time::Duration::from_secs(1));
        }
        bail!("the service is still running a minute after it was asked to stop")
    }

    fn start_service(&mut self) -> Result<()> {
        println!("Starting the service");
        crate::service::start()
    }

    fn healthy(&mut self) -> bool {
        crate::service::healthy(&self.probe)
    }

    fn point_current(&mut self, version_dir: &Path) -> Result<()> {
        #[cfg(windows)]
        if let Some((client, new_dir, work)) = &self.gstreamer {
            if version_dir == new_dir.as_path() {
                ensure_gstreamer(client, new_dir, work)?;
            }
        }
        swap_current(&self.prefix, version_dir)
    }

    fn pause(&mut self, how_long: std::time::Duration) {
        std::thread::sleep(how_long);
    }

    fn say(&mut self, line: &str) {
        println!("{line}");
    }
}

/// Where the receipt is rewritten after a successful swap: next to the config
/// the installer chose, so a user-scope install is not upgraded into /etc.
fn receipt_path(receipt: &InstallReceipt) -> PathBuf {
    receipt
        .config
        .parent()
        .unwrap_or(Path::new("/etc/tentaflow"))
        .join("install-receipt.json")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn prerelease_jest_ponizej_wydania() {
        assert!(Version::parse("0.0.2") > Version::parse("0.0.2-alpha"));
        assert!(Version::parse("0.0.2-beta") > Version::parse("0.0.2-alpha"));
    }

    #[cfg(unix)]
    #[test]
    fn archiwum_bez_katalogu_wydania_jest_odrzucane() {
        let tmp = tempfile::tempdir().unwrap();
        let stray = tmp.path().join("stray");
        fs::create_dir_all(&stray).unwrap();
        fs::write(stray.join("tentaflow"), "binarka").unwrap();
        let archive = tmp.path().join("bad.tar.gz");
        let enc = flate2::write::GzEncoder::new(
            fs::File::create(&archive).unwrap(),
            flate2::Compression::fast(),
        );
        let mut tar = tar::Builder::new(enc);
        tar.append_dir_all("stray", &stray).unwrap();
        tar.into_inner().unwrap().finish().unwrap();

        let into = tmp.path().join("out");
        fs::create_dir_all(&into).unwrap();
        assert!(unpack(&archive, &into).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn a_release_that_would_fill_the_disk_is_refused() {
        let tmp = tempfile::tempdir().unwrap();
        let release = tmp.path().join("tentaflow-v0.7.0");
        fs::create_dir_all(&release).unwrap();
        fs::write(release.join("tentaflow"), vec![0u8; 3_000_000]).unwrap();
        fs::write(release.join("LICENSE"), b"text").unwrap();
        let archive = tmp.path().join("release.tar.gz");
        let packer = flate2::write::GzEncoder::new(
            fs::File::create(&archive).unwrap(),
            flate2::Compression::fast(),
        );
        let mut tar = tar::Builder::new(packer);
        tar.append_dir_all("tentaflow-v0.7.0", &release).unwrap();
        tar.into_inner().unwrap().finish().unwrap();

        let bytes = unpacked_bytes(&archive).unwrap();

        assert_eq!(bytes, 3_000_004);
        let err = check_room(bytes, tmp.path(), Some(bytes)).unwrap_err();
        assert!(err.to_string().contains("Nothing was changed"), "{err}");
        check_room(bytes, tmp.path(), Some(u64::MAX)).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn only_a_version_nobody_needs_is_removed() {
        use tentaflow_core::upgrade::journal::{Journal, Phase};
        let tmp = tempfile::tempdir().unwrap();
        let receipt = InstallReceipt {
            prefix: tmp.path().join("prefix"),
            home: tmp.path().join("home"),
            ..receipt()
        };
        fs::create_dir_all(&receipt.home).unwrap();
        let old = receipt.prefix.join("versions/0.6.0-beta");
        let new = receipt.prefix.join("versions/0.7.0");
        fs::create_dir_all(&old).unwrap();
        fs::create_dir_all(&new).unwrap();
        swap_current(&receipt.prefix, &old).unwrap();

        remove_if_unused(&receipt, &old);
        assert!(old.exists(), "`current` names it");

        let mut journal = Journal::new("0.6.0-beta", &old, "0.7.0", &new, &receipt.prefix);
        journal.enter(&receipt.home, Phase::RollingBack).unwrap();
        remove_if_unused(&receipt, &new);
        assert!(new.exists(), "the update is not finished");

        journal.enter(&receipt.home, Phase::Aborted).unwrap();
        remove_if_unused(&receipt, &new);
        assert!(!new.exists());
        assert!(old.exists());
    }

    #[cfg(unix)]
    #[test]
    fn a_program_this_computer_cannot_run_is_told_apart() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::tempdir().unwrap();
        let program = tmp.path().join("tentaflow");
        let put = |text: &str| {
            let staged = tmp.path().join("staged");
            fs::write(&staged, text).unwrap();
            fs::set_permissions(&staged, fs::Permissions::from_mode(0o755)).unwrap();
            fs::rename(&staged, &program).unwrap();
        };
        put("#!/bin/sh\necho tentaflow 0.7.0\n");
        runs_here(tmp.path()).unwrap();
        put("#!/bin/sh\necho 'libwhisper_tf.so: cannot open shared object file' >&2\nexit 127\n");
        let err = runs_here(tmp.path()).unwrap_err().to_string();
        assert!(err.contains("libwhisper_tf.so"), "{err}");
        fs::remove_file(&program).unwrap();
        assert!(runs_here(tmp.path()).is_err());
    }

    #[test]
    fn suma_kontrolna_zgadza_sie_z_sha256sum() {
        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join("plik");
        fs::write(&file, b"tentaflow").unwrap();
        // sha256("tentaflow") per coreutils sha256sum - the digest the release
        // .sha256 files are made with.
        assert_eq!(
            sha256_of(&file).unwrap(),
            "3c2cd2412335000ff0431dfc2d6b10627d98adf652610201f186592e8ead52bb"
        );
    }

    fn receipt() -> InstallReceipt {
        InstallReceipt {
            version: "0.6.0-beta".into(),
            edition: "full".into(),
            variant: "vulkan".into(),
            target: "x86_64-unknown-linux-gnu".into(),
            prefix: "/opt/tentaflow".into(),
            config: "/etc/tentaflow/config.toml".into(),
            home: "/var/lib/tentaflow".into(),
            service_scope: "system".into(),
        }
    }

    #[test]
    fn the_installed_version_is_the_one_of_the_installation_not_of_this_program() {
        let tmp = tempfile::tempdir().unwrap();
        let installed = InstallReceipt {
            version: "0.0.1-beta".into(),
            prefix: tmp.path().into(),
            ..receipt()
        };
        assert_eq!(installed_version(Some(&installed)), "0.0.1-beta");
        assert_eq!(installed_version(None), env!("CARGO_PKG_VERSION"));

        // The new version finished an update after its updater was gone, so
        // the receipt still names the old one.
        let new = tmp.path().join("versions").join("0.0.2");
        fs::create_dir_all(&new).unwrap();
        swap_current(tmp.path(), &new).unwrap();
        assert_eq!(installed_version(Some(&installed)), "0.0.2");
    }

    #[test]
    fn an_archive_from_disk_must_be_a_release_of_this_installation() {
        let ours =
            format!("tentaflow-v0.7.0-beta-x86_64-unknown-linux-gnu-full-vulkan.{ARCHIVE_EXT}");
        assert_eq!(
            release_tag_of(Path::new(&ours), &receipt()).unwrap(),
            "v0.7.0-beta"
        );
        for other in [
            format!("tentaflow-v0.7.0-x86_64-unknown-linux-gnu-full-cuda12.{ARCHIVE_EXT}"),
            format!("tentaflow-v0.7.0-aarch64-apple-darwin-full-vulkan.{ARCHIVE_EXT}"),
            format!("tentaflow--x86_64-unknown-linux-gnu-full-vulkan.{ARCHIVE_EXT}"),
            "notes.txt".to_string(),
        ] {
            assert!(
                release_tag_of(Path::new(&other), &receipt()).is_err(),
                "{other}"
            );
        }
        assert_eq!(
            sidecar_sha256(Path::new("/srv/a.tar.gz")),
            PathBuf::from("/srv/a.tar.gz.sha256")
        );
    }

    #[test]
    fn an_archive_whose_checksum_does_not_match_is_refused() {
        let tmp = tempfile::tempdir().unwrap();
        let archive = tmp.path().join("release.tar.gz");
        fs::write(&archive, b"tentaflow").unwrap();
        let sums = tmp.path().join("release.tar.gz.sha256");
        fs::write(
            &sums,
            "3c2cd2412335000ff0431dfc2d6b10627d98adf652610201f186592e8ead52bb  release.tar.gz\n",
        )
        .unwrap();
        verify_checksum(&archive, &sums).unwrap();

        fs::write(&archive, b"tentaflow, changed on the way").unwrap();
        let err = verify_checksum(&archive, &sums).unwrap_err().to_string();
        assert!(err.contains("checksum mismatch"), "{err}");
        assert!(err.contains("nothing was installed"), "{err}");

        fs::write(&sums, "").unwrap();
        assert!(verify_checksum(&archive, &sums).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn podmiana_symlinku_nigdy_nie_zostawia_pustego_current() {
        let tmp = tempfile::tempdir().unwrap();
        let prefix = tmp.path();
        let old = prefix.join("versions/0.0.1");
        let new = prefix.join("versions/0.0.2");
        fs::create_dir_all(&old).unwrap();
        fs::create_dir_all(&new).unwrap();

        swap_current(prefix, &old).unwrap();
        assert_eq!(fs::read_link(prefix.join("current")).unwrap(), old);

        // The second swap goes over an existing symlink, which is the case that
        // an unlink-then-link implementation gets wrong.
        swap_current(prefix, &new).unwrap();
        assert_eq!(fs::read_link(prefix.join("current")).unwrap(), new);
        assert!(!prefix.join("current.new").exists());
    }
}
