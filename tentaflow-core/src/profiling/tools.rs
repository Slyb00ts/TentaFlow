//! The programs measuring needs on this server: which ones for its system and
//! its cards, whether they work, and how to install the missing ones.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::LazyLock;
use std::time::{Duration, Instant};

use parking_lot::Mutex;
use tentaflow_protocol::profiling::{
    GpuVendor, ProfileMachine, ProfilingInstallState, ProfilingProgram,
};

use crate::elevation::ElevationToken;
use crate::mesh::node_info_collector::{
    collect_os_distro, detect_gpus_cached, local_hostname, total_memory_mb,
};
use crate::mesh::peer_store::GpuVendor as Maker;

/// What this server is made of, as far as measuring cares.
pub struct Machine {
    pub info: ProfileMachine,
    /// The makers of its cards.
    pub makers: Vec<GpuVendor>,
    /// Where each card of `info.cards` sits, for the tools that count the cards
    /// their own way.
    slots: Vec<(Maker, Option<String>)>,
}

impl Machine {
    /// Asks the drivers of the cards, so not for a thread that serves others.
    pub fn read() -> Self {
        let cards = detect_gpus_cached();
        let mut makers = on_the_bus();
        for card in &cards {
            let maker = match card.vendor {
                Maker::Nvidia => GpuVendor::Nvidia,
                Maker::Amd => GpuVendor::Amd,
                Maker::Intel => GpuVendor::Intel,
                Maker::Apple => GpuVendor::Apple,
                Maker::Other => continue,
            };
            if !makers.contains(&maker) {
                makers.push(maker);
            }
        }
        let mut system = sysinfo::System::new();
        system.refresh_cpu_list(sysinfo::CpuRefreshKind::nothing());
        let info = ProfileMachine {
            name: local_hostname(),
            system: collect_os_distro(),
            cpu: system.cpus().first().map(|c| c.brand().trim().to_owned()).unwrap_or_default(),
            cores: system.cpus().len() as u32,
            memory_bytes: total_memory_mb() << 20,
            cards: cards.iter().map(|c| c.name.clone()).collect(),
        };
        let slots = cards.into_iter().map(|c| (c.vendor, c.pci_bus_id)).collect();
        Self { info, makers, slots }
    }

    /// The number the report uses for the card in this slot of the PCI bus.
    pub fn card_at(&self, slot: &str) -> Option<u32> {
        // The number of the bus domain is written with four or eight digits.
        let same = |s: &str| s.trim_start_matches('0').eq_ignore_ascii_case(slot.trim_start_matches('0'));
        let at = self.slots.iter().position(|(_, s)| s.as_deref().is_some_and(same));
        at.map(|at| at as u32)
    }

    /// The same for the `nth` card of one maker.
    pub fn nth_of(&self, maker: Maker, nth: usize) -> Option<u32> {
        let mut own = (0u32..).zip(&self.slots).filter(|(_, (m, _))| *m == maker);
        own.nth(nth).map(|(at, _)| at)
    }
}

/// Cards that sit in the machine, also those without a working driver.
#[cfg(target_os = "linux")]
fn on_the_bus() -> Vec<GpuVendor> {
    let mut makers = Vec::new();
    for device in std::fs::read_dir("/sys/bus/pci/devices").into_iter().flatten().flatten() {
        let word = |name: &str| {
            std::fs::read_to_string(device.path().join(name)).unwrap_or_default().trim().to_owned()
        };
        // 03 = a display, 12 = a card that only computes.
        if !["0x03", "0x12"].iter().any(|class| word("class").starts_with(class)) {
            continue;
        }
        let maker = match word("vendor").as_str() {
            "0x10de" => GpuVendor::Nvidia,
            "0x1002" => GpuVendor::Amd,
            "0x8086" => GpuVendor::Intel,
            _ => continue,
        };
        if !makers.contains(&maker) {
            makers.push(maker);
        }
    }
    makers
}

#[cfg(not(target_os = "linux"))]
fn on_the_bus() -> Vec<GpuVendor> {
    Vec::new()
}

struct Tool {
    id: &'static str,
    name: &'static str,
    /// The maker of the card it is for; `None` = every server.
    card: Option<GpuVendor>,
    /// Asks it for its version. `None` = it is part of the system.
    version: Option<&'static str>,
    /// Installs it, as the administrator, with `HELPERS` before it.
    install: Option<&'static str>,
    size_mb: u32,
}

#[cfg(target_os = "linux")]
const TOOLS: &[Tool] = &[
    Tool {
        id: "perf",
        name: "perf",
        card: None,
        version: Some("--version"),
        // On Ubuntu it belongs to the running kernel; on Debian to its own package.
        install: Some(
            r#"case $kind in
apt) case " $ID $ID_LIKE " in
     *" ubuntu "*) add linux-tools-common "linux-tools-$(uname -r)" || add linux-tools-generic ;;
     *) add linux-perf ;;
     esac ;;
*) add perf ;;
esac"#,
        ),
        size_mb: 20,
    },
    Tool {
        id: "nvidia-smi",
        name: "nvidia-smi",
        card: Some(GpuVendor::Nvidia),
        version: Some("--version"),
        install: None,
        size_mb: 0,
    },
    Tool {
        id: "nsys",
        name: "NVIDIA Nsight Systems",
        card: Some(GpuVendor::Nvidia),
        version: Some("--version"),
        install: Some(
            r#"site=https://developer.download.nvidia.com
key=$site/compute/cuda/repos/ubuntu1804/x86_64/7fa2af80.pub
case $(uname -m) in x86_64) deb=amd64 rpm=x86_64 ;; *) deb=arm64 rpm=arm64 ;; esac
case $kind in
apt) add curl gnupg ca-certificates || exit 1
     major=${VERSION_ID%%.*}
     case " $ID $ID_LIKE " in
     *" ubuntu "*) of=ubuntu2204; [ "$major" -ge 24 ] && of=ubuntu2404; [ "$major" -ge 26 ] && of=ubuntu2604 ;;
     *) of=ubuntu2204; [ "$major" -ge 13 ] && of=ubuntu2404 ;;
     esac
     ring=/usr/share/keyrings/nvidia-devtools-keyring.gpg
     curl -fsSL "$key" | gpg --dearmor --yes -o $ring || exit 1
     echo "deb [signed-by=$ring] $site/devtools/repos/$of/$deb/ /" >/etc/apt/sources.list.d/nvidia-devtools.list
     add nsight-systems-cli ;;
dnf) case $ID in
     fedora) of=rhel10 ;;
     *) of=rhel${VERSION_ID%%.*} ;;
     esac
     cat >/etc/yum.repos.d/nvidia-devtools.repo <<REPO
[nvidia-devtools]
name=NVIDIA devtools
baseurl=$site/devtools/repos/$of/$rpm/
enabled=1
gpgcheck=1
repo_gpgcheck=0
gpgkey=$key
REPO
     add nsight-systems-cli ;;
*) none ;;
esac"#,
        ),
        size_mb: 233,
    },
    Tool {
        id: "rocprofv3",
        name: "ROCprofiler-SDK",
        card: Some(GpuVendor::Amd),
        version: Some("--version"),
        // Beside a ROCm that is there already, its own profiler.
        install: Some(
            r#"[ -d /opt/rocm ] && add rocprofiler-sdk && exit 0
site=https://stable.repo.amd.com/rocm
case $kind in
apt) add curl ca-certificates || exit 1
     major=${VERSION_ID%%.*}
     case " $ID $ID_LIKE " in
     *" ubuntu "*) of=ubuntu2204; [ "$major" -ge 24 ] && of=ubuntu2404; [ "$major" -ge 26 ] && of=ubuntu2604 ;;
     *) of=debian12; [ "$major" -ge 13 ] && of=debian13 ;;
     esac
     ring=/usr/share/keyrings/amd-rocm-keyring.asc
     curl -fsSL $site/gpg/packages.gpg -o $ring || exit 1
     echo "deb [arch=amd64 signed-by=$ring] $site/core/packages/$of stable main" >/etc/apt/sources.list.d/amd-rocm.list
     add amdrocm-profiler-base ;;
dnf) case $ID in
     fedora) of=rhel10 ;;
     *) of=rhel${VERSION_ID%%.*} ;;
     esac
     cat >/etc/yum.repos.d/amd-rocm.repo <<REPO
[amd-rocm]
name=AMD ROCm
baseurl=$site/core/packages/$of/x86_64
enabled=1
gpgcheck=1
gpgkey=$site/gpg/packages.gpg
REPO
     add amdrocm-profiler-base ;;
*) none ;;
esac"#,
        ),
        size_mb: 230,
    },
    Tool {
        id: "intel_gpu_top",
        name: "Intel GPU tools",
        card: Some(GpuVendor::Intel),
        // It has no question for the version; this one only lists the cards.
        version: Some("-L"),
        install: Some(
            r#"case $kind in
dnf) add igt-gpu-tools ;;
apk) add igt-gpu-tools ;;
*) add intel-gpu-tools ;;
esac"#,
        ),
        size_mb: 10,
    },
];

#[cfg(target_os = "macos")]
const TOOLS: &[Tool] =
    &[Tool { id: "sample", name: "sample", card: None, version: None, install: None, size_mb: 0 }];

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
const TOOLS: &[Tool] = &[];

/// `$kind` is the package manager, `add` installs with it, `none` says that
/// there is no package for this system.
const HELPERS: &str = r#"ID=; ID_LIKE=; VERSION_ID=0; . /etc/os-release
export DEBIAN_FRONTEND=noninteractive
none() { echo "no package for $ID $VERSION_ID"; exit 1; }
kind=; for k in apt-get dnf zypper pacman apk; do command -v $k >/dev/null && { kind=${k%-get}; break; }; done
add() {
  case $kind in
  apt) apt-get -q -o DPkg::Lock::Timeout=300 update; apt-get -q -y -o DPkg::Lock::Timeout=300 install "$@" ;;
  dnf) dnf -y install "$@" ;;
  zypper) zypper -n install "$@" ;;
  pacman) pacman -S --noconfirm --needed "$@" ;;
  apk) apk add "$@" ;;
  *) none ;;
  esac
}
"#;

fn tool(id: &str) -> Option<&'static Tool> {
    TOOLS.iter().find(|t| t.id == id)
}

#[derive(Clone)]
struct Found {
    path: PathBuf,
    version: String,
}

/// Asking a program for its version takes a while and the answer rarely changes.
const KEPT: Duration = Duration::from_secs(60);
static SEEN: LazyLock<Mutex<HashMap<&'static str, (Instant, Option<Found>)>>> =
    LazyLock::new(Mutex::default);

fn look(tool: &'static Tool) -> Option<Found> {
    if let Some((at, found)) = SEEN.lock().get(tool.id) {
        if at.elapsed() < KEPT {
            return found.clone();
        }
    }
    let found = places(tool.id).find_map(|path| {
        let Some(question) = tool.version else {
            return Some(Found { path, version: String::new() });
        };
        // Being there is not enough: on Ubuntu `perf` is a script that looks for
        // the one of the running kernel.
        let said = std::process::Command::new(&path)
            .arg(question)
            .env("LC_ALL", "C")
            .stdin(std::process::Stdio::null())
            .output()
            .ok()?;
        said.status.success().then(|| Found {
            path,
            version: version_in(&String::from_utf8_lossy(&said.stdout)),
        })
    });
    SEEN.lock().insert(tool.id, (Instant::now(), found.clone()));
    found
}

/// The directories of the system before the rest of `PATH`: some of these
/// programs run as the administrator.
fn places(name: &str) -> impl Iterator<Item = PathBuf> + '_ {
    let mut dirs: Vec<PathBuf> =
        ["/usr/bin", "/usr/sbin", "/usr/local/bin", "/opt/rocm/bin"].map(PathBuf::from).into();
    // ROCm 10 has a directory for each version: `/opt/rocm/core-10.2`.
    let mut rocm: Vec<PathBuf> = std::fs::read_dir("/opt/rocm")
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.path().join("bin"))
        .collect();
    rocm.sort();
    dirs.extend(rocm.into_iter().rev());
    dirs.extend(std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default()));
    dirs.into_iter().map(move |dir| dir.join(name)).filter(|file| file.is_file())
}

/// "perf version 7.3.6-100.fc43.x86_64" → "7.3.6"
fn version_in(said: &str) -> String {
    said.split(|c: char| !(c.is_ascii_digit() || c == '.'))
        .find(|w| w.contains('.') && w.starts_with(|c: char| c.is_ascii_digit()))
        .map(|w| w.trim_end_matches('.').to_owned())
        .unwrap_or_default()
}

/// Where a program is, once it is known to work.
pub fn find(id: &str) -> Option<PathBuf> {
    look(tool(id)?).map(|found| found.path)
}

/// The same, ready for a command of `sh`.
#[cfg(unix)]
pub fn path(id: &str) -> Result<String, String> {
    find(id)
        .map(|path| super::shell::quote(&path.to_string_lossy()))
        .ok_or_else(|| super::sources::Blocked::Tool.as_str().to_owned())
}

pub fn version(id: &str) -> Option<String> {
    look(tool(id)?).map(|found| found.version)
}

/// The programs for this server, there or missing.
pub fn list(machine: &Machine) -> Vec<ProfilingProgram> {
    let fits = |t: &&Tool| t.card.is_none_or(|card| machine.makers.contains(&card));
    let row = |t: &'static Tool| {
        let found = look(t);
        ProfilingProgram {
            id: t.id.into(),
            name: t.name.into(),
            version: found.as_ref().map(|f| f.version.clone()),
            path: found.map(|f| f.path.to_string_lossy().into_owned()),
            can_install: t.install.is_some(),
            size_mb: t.size_mb,
        }
    };
    TOOLS.iter().filter(fits).map(row).collect()
}

static INSTALL: Mutex<Option<ProfilingInstallState>> = Mutex::new(None);

/// How the installation goes, or how the last one ended.
pub fn installing() -> Option<ProfilingInstallState> {
    INSTALL.lock().clone()
}

/// Installs the programs one after another, in the background. `false` when an
/// installation is going on already.
pub fn install(ids: &[String], password: Option<ElevationToken>) -> Result<bool, String> {
    let mut wanted = Vec::new();
    for id in ids {
        match tool(id) {
            Some(t @ Tool { install: Some(_), .. }) => wanted.push(t),
            _ => return Err(format!("profiling.no_install: {id}")),
        }
    }
    let Some(first) = wanted.first() else { return Err("profiling.no_install".into()) };
    {
        let mut state = INSTALL.lock();
        if state.as_ref().is_some_and(|s| !s.finished) {
            return Ok(false);
        }
        *state = Some(ProfilingInstallState {
            program: first.id.into(),
            done: 0,
            all: wanted.len() as u32,
            line: String::new(),
            finished: false,
            error: None,
        });
    }
    tokio::spawn(async move {
        let error = add_all(&wanted, password).await.err();
        if let Some(state) = INSTALL.lock().as_mut() {
            state.finished = true;
            state.error = error;
        }
    });
    Ok(true)
}

fn tell(change: impl FnOnce(&mut ProfilingInstallState)) {
    if let Some(state) = INSTALL.lock().as_mut() {
        change(state);
    }
}

#[cfg(unix)]
async fn add_all(wanted: &[&'static Tool], password: Option<ElevationToken>) -> Result<(), String> {
    /// What the package manager said before it gave up.
    const TOLD: usize = 6;
    let mut sh =
        super::shell::Shell::open(password.as_ref()).await.map_err(|e| e.to_string())?;
    for t in wanted {
        tell(|s| s.program = t.id.into());
        let mut last = std::collections::VecDeque::with_capacity(TOLD);
        // In a shell of its own: the script may leave with `exit`.
        let script = format!("( {HELPERS}{} )", t.install.unwrap_or_default());
        let worked = sh
            .each(&script, |line| {
                let line = line.trim();
                if !line.is_empty() {
                    if last.len() == TOLD {
                        last.pop_front();
                    }
                    last.push_back(line.to_owned());
                    tell(|s| s.line = line.to_owned());
                }
            })
            .await?;
        SEEN.lock().remove(t.id);
        let t = *t;
        let there = tokio::task::spawn_blocking(move || look(t).is_some()).await.unwrap_or(false);
        if !there {
            let said = last.make_contiguous().join("\n");
            let what = if worked { "installed, but it does not run" } else { "not installed" };
            return Err(format!("{what}\n{said}"));
        }
        tracing::info!(program = t.id, "installed a program for measuring");
        tell(|s| s.done += 1);
    }
    Ok(())
}

#[cfg(not(unix))]
async fn add_all(_: &[&'static Tool], _: Option<ElevationToken>) -> Result<(), String> {
    Err(super::sources::Blocked::System.as_str().into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_version_is_found_in_what_a_program_says() {
        assert_eq!(version_in("perf version 7.3.6-100.fc43.x86_64\n"), "7.3.6");
        assert_eq!(
            version_in("NVIDIA Nsight Systems version 2025.6.3.541-256337736014v0"),
            "2025.6.3.541"
        );
        assert_eq!(version_in("no number"), "");
    }

    #[test]
    fn a_card_is_known_by_its_slot_however_it_is_written() {
        let machine = Machine {
            info: ProfileMachine::default(),
            makers: vec![],
            slots: vec![
                (Maker::Intel, None),
                (Maker::Nvidia, Some("00000000:C1:00.0".into())),
                (Maker::Nvidia, Some("00000000:01:00.0".into())),
            ],
        };
        assert_eq!(machine.nth_of(Maker::Nvidia, 1), Some(2));
        assert_eq!(machine.nth_of(Maker::Amd, 0), None);
        assert_eq!(machine.card_at("0000:c1:00.0"), Some(1));
        assert_eq!(machine.card_at("0000:01:00.0"), Some(2));
        assert_eq!(machine.card_at("0000:81:00.0"), None);
    }

    /// The scripts are never run by a test, but `sh` can read them.
    #[cfg(unix)]
    #[test]
    fn every_installation_is_a_script_sh_can_read() {
        for t in TOOLS {
            let script = format!("{HELPERS}{}", t.install.unwrap_or_default());
            let read = std::process::Command::new("sh").args(["-n", "-c", &script]).output().unwrap();
            assert!(read.status.success(), "{}: {}", t.id, String::from_utf8_lossy(&read.stderr));
        }
    }
}
