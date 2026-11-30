// =============================================================================
// Plik: mesh/node_info_collector.rs
// Opis: Zbieranie informacji o lokalnym systemie - hostname, OS, CPU, RAM, GPU,
//       sieci. Cross-platform: Linux, macOS, Windows, iOS, Android.
//       GPU detection przez wgpu dotyczy tylko targetow niemobilnych.
//       Live metryki GPU: nvidia-smi (NVIDIA),
//       ioreg (macOS Apple Silicon), amd-smi/sysfs (AMD), sysfs hwmon (Intel),
//       sysfs kgsl/mali (Android).
//       Wyniki uzywane do wymiany NodeInfo z peerami przez QUIC.
// =============================================================================

use std::collections::HashMap;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use crate::mesh::peer_store::{NodeInfo, PeerContainerInfo, PeerGpuInfo, PeerNetworkInfo};
use parking_lot::Mutex;
use std::net::IpAddr;
use sysinfo::{Networks, System};
use tracing::warn;

/// Wspoldzielona instancja System - trzymana miedzy wywolaniami
/// zeby CPU usage byl obliczany na podstawie delty od ostatniego refresha
fn sys() -> &'static Mutex<System> {
    static C: OnceLock<Mutex<System>> = OnceLock::new();
    C.get_or_init(|| {
        let mut s = System::new_all();
        s.refresh_all();
        Mutex::new(s)
    })
}

/// Cache wynikow GPU - unika spawnowania procesow co 500ms
fn gpu_cache() -> &'static Mutex<(Instant, Vec<PeerGpuInfo>)> {
    static C: OnceLock<Mutex<(Instant, Vec<PeerGpuInfo>)>> = OnceLock::new();
    C.get_or_init(|| Mutex::new((Instant::now() - Duration::from_secs(10), vec![])))
}

/// Instancja Networks z sysinfo - cross-platform (Linux, macOS, Windows)
fn networks() -> &'static Mutex<Networks> {
    static C: OnceLock<Mutex<Networks>> = OnceLock::new();
    C.get_or_init(|| {
        let mut nets = Networks::new_with_refreshed_list();
        nets.refresh(false);
        Mutex::new(nets)
    })
}

/// Poprzedni odczyt sieci - do liczenia delt rx/tx per second
fn net_prev() -> &'static Mutex<(Instant, HashMap<String, (u64, u64)>)> {
    static C: OnceLock<Mutex<(Instant, HashMap<String, (u64, u64)>)>> = OnceLock::new();
    C.get_or_init(|| Mutex::new((Instant::now(), HashMap::new())))
}

/// Cache wyniku detekcji sieci - `detect_networks` robi `nets.refresh` plus per
/// interfejs garsc syscalli/odczytow `/sys` (carrier, MAC, typ, RDMA, speed, NUMA,
/// gateway). To dane topologiczne, stabilne miedzy zdarzeniami sieciowymi, wiec
/// odczytywanie ich co 500ms (heartbeat) niepotrzebnie pali CPU. Cache z krotkim
/// TTL zostawia rate'y rx/tx liczone nad oknem TTL (rownie dokladne), a zdejmuje
/// burze syscalli z idle.
fn net_cache() -> &'static Mutex<(Instant, Vec<PeerNetworkInfo>)> {
    static C: OnceLock<Mutex<(Instant, Vec<PeerNetworkInfo>)>> = OnceLock::new();
    C.get_or_init(|| Mutex::new((Instant::now() - Duration::from_secs(10), vec![])))
}

/// TTL detekcji sieci - zgodny z cache'em GPU; heartbeat (500ms) nie potrzebuje
/// sub-2s ziarnistosci topologii ani rate'ow.
const NET_CACHE_TTL: Duration = Duration::from_secs(2);

/// Cache'owany wariant `detect_networks`: zwraca ostatni wynik, jesli swiezszy niz
/// `NET_CACHE_TTL`, inaczej liczy na nowo. Eliminuje per-500ms storm syscalli.
fn detect_networks_cached() -> Vec<PeerNetworkInfo> {
    {
        let cache = net_cache().lock();
        if cache.0.elapsed() < NET_CACHE_TTL {
            return cache.1.clone();
        }
    }
    let result = detect_networks();
    {
        let mut cache = net_cache().lock();
        *cache = (Instant::now(), result.clone());
    }
    result
}

/// Klasyfikacja producenta GPU po fragmentach nazwy adaptera. Heurystyka
/// case-insensitive - wystarczajaca dla wgpu adapter_info.name (Vulkan/Metal/DX12
/// zwracaja oficjalne marketingowe nazwy w stylu "NVIDIA GeForce RTX 4090").
pub fn infer_vendor(name: &str) -> crate::mesh::peer_store::GpuVendor {
    use crate::mesh::peer_store::GpuVendor;
    let n = name.to_lowercase();
    if n.contains("nvidia")
        || n.contains("geforce")
        || n.contains("rtx")
        || n.contains("gtx")
        || n.contains("tesla")
        || n.contains("quadro")
        || n.contains("a100")
        || n.contains("h100")
        || n.contains("h200")
        || n.contains("gh200")
    {
        GpuVendor::Nvidia
    } else if n.contains("amd")
        || n.contains("radeon")
        || n.contains("rx ")
        || n.contains("vega")
        || n.contains("instinct")
        || n.contains("mi100")
        || n.contains("mi200")
        || n.contains("mi300")
    {
        GpuVendor::Amd
    } else if n.contains("intel")
        || n.contains("iris")
        || n.contains("arc ")
        || n.contains("uhd")
        || n.contains("hd graphics")
    {
        GpuVendor::Intel
    } else if n.contains("apple")
        || n.contains("m1")
        || n.contains("m2")
        || n.contains("m3")
        || n.contains("m4")
    {
        GpuVendor::Apple
    } else {
        GpuVendor::Other
    }
}

/// GPU z wgpu - enumerowane w tle. NIE blokuje startu mesh.
/// None = jeszcze nie gotowe lub nie zainicjalizowane, Some = wynik.
#[cfg(not(any(target_os = "ios", target_os = "android")))]
static WGPU_RESULT: std::sync::OnceLock<Mutex<Option<Vec<PeerGpuInfo>>>> =
    std::sync::OnceLock::new();

/// Hidden argv flag: the process becomes a one-shot GPU probe.
///
/// wgpu loads Vulkan drivers from the ICD manifests found on disk. A manifest
/// left behind by a removed card (e.g. `nvidia_icd.json` from `nvidia-utils`, when
/// neither the card nor the kernel module is present) makes the loader dlopen a
/// library that dies with SIGSEGV. `catch_unwind` cannot catch that, and
/// `panic = "abort"` in the release profile does not shield against a panic
/// either - so the enumeration runs in a re-exec'd child: a driver crash kills
/// the probe, never the node.
pub const GPU_PROBE_ARG: &str = "--tentaflow-gpu-probe";

/// Maximum lifetime of the GPU probe.
#[cfg(not(any(target_os = "ios", target_os = "android")))]
const GPU_PROBE_DEADLINE: Duration = Duration::from_secs(3);

/// Path of the running application - `main()` registers it so the probe can
/// re-exec. Unset (tests, embedders) means no isolation and in-process
/// enumeration: under libtest argv belongs to the harness, so re-exec'ing the
/// test binary with an unknown argument is pointless.
#[cfg(not(any(target_os = "ios", target_os = "android")))]
static GPU_PROBE_EXE: OnceLock<std::path::PathBuf> = OnceLock::new();

/// Registers the application binary as the GPU probe target. Called once from `main()`.
#[cfg(not(any(target_os = "ios", target_os = "android")))]
pub fn set_gpu_probe_executable(exe: std::path::PathBuf) {
    let _ = GPU_PROBE_EXE.set(exe);
}

#[cfg(any(target_os = "ios", target_os = "android"))]
pub fn set_gpu_probe_executable(_exe: std::path::PathBuf) {}

/// Probe-mode entry point: prints the GPUs as JSON on stdout and returns the exit
/// code. `None` = not a probe, the normal startup must continue.
#[cfg(not(any(target_os = "ios", target_os = "android")))]
pub fn maybe_run_gpu_probe_entrypoint() -> Option<i32> {
    if std::env::args().nth(1).as_deref() == Some(GPU_PROBE_ARG) {
        Some(run_gpu_probe())
    } else {
        None
    }
}

#[cfg(any(target_os = "ios", target_os = "android"))]
pub fn maybe_run_gpu_probe_entrypoint() -> Option<i32> {
    None
}

/// Probe body. Runs from `main()` before any thread exists, so `set_var` is safe
/// here and does not touch the parent process environment.
#[cfg(not(any(target_os = "ios", target_os = "android")))]
fn run_gpu_probe() -> i32 {
    #[cfg(target_os = "linux")]
    apply_safe_icd_filter();

    // Loader layers (implicit ones included) dlopen vendor libraries too - the probe
    // does not need them, and each one is another crash source.
    std::env::set_var("VK_LOADER_LAYERS_DISABLE", "*");

    let gpus = enumerate_gpus(probe_backends());
    let json = match serde_json::to_string(&gpus) {
        Ok(json) => json,
        Err(e) => {
            warn!("gpu probe: serializacja wynikow nieudana: {e}");
            return 1;
        }
    };

    // `serde_json::to_writer(Stdout)` bypasses the LineWriter buffer, and without a
    // flush the parent may miss the JSON before the pipe closes.
    use std::io::Write;
    let stdout = std::io::stdout();
    let mut out = stdout.lock();
    if writeln!(out, "{json}").and_then(|_| out.flush()).is_err() {
        return 1;
    }
    0
}

/// Backends for the probe. On Linux we stay on Vulkan: the GL/GLVND path is a
/// separate dlopen (`10_nvidia.json`) the ICD filter does not cover, and every
/// real card is visible through Vulkan anyway. Other platforms unchanged.
#[cfg(not(any(target_os = "ios", target_os = "android")))]
fn probe_backends() -> wgpu::Backends {
    #[cfg(target_os = "linux")]
    {
        wgpu::Backends::VULKAN
    }
    #[cfg(not(target_os = "linux"))]
    {
        wgpu::Backends::all()
    }
}

/// Minimum interval between GPU detection attempts. The probe runs as a separate
/// process (a re-exec of the binary), so without this limit a failed attempt
/// would repeat on every heartbeat.
#[cfg(not(any(target_os = "ios", target_os = "android")))]
const GPU_PROBE_RETRY_INTERVAL: Duration = Duration::from_secs(60);

/// Timestamp of the last attempt. Doubles as a lock - the probe has a 3 s
/// deadline, so the `GPU_PROBE_RETRY_INTERVAL` window never cuts a live attempt,
/// and a 500 ms heartbeat cannot stack parallel re-execs.
#[cfg(not(any(target_os = "ios", target_os = "android")))]
static GPU_LAST_PROBE: Mutex<Option<Instant>> = Mutex::new(None);

/// Startuje wgpu enumeration w tle - wywolaj raz przy starcie aplikacji.
/// Nie blokuje - wynik bedzie dostepny pozniej.
#[cfg(not(any(target_os = "ios", target_os = "android")))]
fn start_wgpu_enumeration() {
    let store = WGPU_RESULT.get_or_init(|| Mutex::new(None));
    // Jesli juz mamy wynik, nie startuj ponownie
    if store.lock().is_some() {
        return;
    }
    {
        let mut last = GPU_LAST_PROBE.lock();
        if let Some(previous) = *last {
            if previous.elapsed() < GPU_PROBE_RETRY_INTERVAL {
                return;
            }
        }
        *last = Some(Instant::now());
    }

    std::thread::spawn(|| {
        let gpus = match std::panic::catch_unwind(probe_gpus) {
            Ok(gpus) => gpus,
            Err(_) => {
                warn!("detekcja GPU przerwana panika");
                None
            }
        };
        // Only a real result reaches the cache - a failed probe leaves `None`, so a
        // later attempt can fill in the cards instead of freezing their absence.
        if let Some(gpus) = gpus {
            if let Some(store) = WGPU_RESULT.get() {
                *store.lock() = Some(gpus);
            }
        }
    });
}

#[cfg(any(target_os = "ios", target_os = "android"))]
fn start_wgpu_enumeration() {}

/// Prefers the out-of-process probe; when no binary is registered (tests,
/// embedders) the in-process enumeration remains.
#[cfg(not(any(target_os = "ios", target_os = "android")))]
fn probe_gpus() -> Option<Vec<PeerGpuInfo>> {
    #[cfg(target_os = "linux")]
    log_skipped_icds();

    match GPU_PROBE_EXE.get() {
        Some(exe) if exe.is_file() => detect_gpus_via_probe(exe, GPU_PROBE_ARG),
        Some(exe) => {
            // After a self-update `current_exe()` may point at a replaced file.
            warn!(exe = %exe.display(), "gpu probe: binarka sondy niedostepna - enumeracja w procesie");
            detect_gpus_wgpu()
        }
        None => detect_gpus_wgpu(),
    }
}

/// Runs the GPU probe as a child process and reads its result.
/// `None` = the probe gave no answer (driver crash, timeout, signal, garbage).
#[cfg(not(any(target_os = "ios", target_os = "android")))]
fn detect_gpus_via_probe(exe: &std::path::Path, arg: &str) -> Option<Vec<PeerGpuInfo>> {
    let mut cmd = std::process::Command::new(exe);
    cmd.arg(arg);
    run_gpu_probe_child(cmd, GPU_PROBE_DEADLINE)
}

/// Probe core: waits for the child until `deadline`, reads stdout and parses the
/// JSON. Split from the `Command` construction so tests can supply any process.
#[cfg(not(any(target_os = "ios", target_os = "android")))]
fn run_gpu_probe_child(
    mut cmd: std::process::Command,
    deadline: Duration,
) -> Option<Vec<PeerGpuInfo>> {
    let mut child = cmd
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()
        .map_err(|e| warn!("gpu probe: nie udalo sie uruchomic sondy: {e}"))
        .ok()?;

    // Read on a separate thread: a chatty child would fill the pipe buffer (64 KiB)
    // and block before the parent reads anything.
    let mut stdout = child.stdout.take()?;
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        use std::io::Read;
        let mut buf = String::new();
        let _ = stdout.read_to_string(&mut buf);
        let _ = tx.send(buf);
    });

    let limit = Instant::now() + deadline;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if Instant::now() < limit => {
                std::thread::sleep(Duration::from_millis(20));
            }
            Ok(None) => {
                warn!("gpu probe: timeout sondy - GPU detection odroczone");
                reap_detached(child);
                return None;
            }
            Err(e) => {
                warn!("gpu probe: try_wait nieudany: {e}");
                reap_detached(child);
                return None;
            }
        }
    };

    // A signal means a driver crash - exactly the diagnosis that motivates the
    // separate-process probe, so we log it explicitly.
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        if let Some(signal) = status.signal() {
            if signal == libc::SIGSEGV {
                warn!("gpu probe: SIGSEGV w sondzie - wyizolowany crash sterownika GPU, detekcja pominieta");
            } else {
                warn!(signal, "gpu probe: sonda zakonczona sygnalem");
            }
            return None;
        }
    }
    if !status.success() {
        warn!(code = ?status.code(), "gpu probe: sonda zwrocila blad");
        return None;
    }

    let out = rx.recv_timeout(Duration::from_secs(1)).ok()?;
    match serde_json::from_str::<Vec<PeerGpuInfo>>(out.trim()) {
        Ok(gpus) => Some(gpus),
        Err(e) => {
            warn!("gpu probe: niepoprawny JSON od sondy: {e}");
            None
        }
    }
}

/// After SIGKILL the child must be reaped so no zombie is left. A process stuck
/// in an uninterruptible state ignores SIGKILL, so reaping goes to a detached
/// thread instead of blocking the heartbeat.
#[cfg(not(any(target_os = "ios", target_os = "android")))]
fn reap_detached(mut child: std::process::Child) {
    let _ = child.kill();
    std::thread::spawn(move || {
        let _ = child.wait();
    });
}

/// Pobiera wynik wgpu enumeration (None jesli jeszcze nie gotowe)
#[cfg(not(any(target_os = "ios", target_os = "android")))]
fn get_wgpu_gpus() -> Option<Vec<PeerGpuInfo>> {
    WGPU_RESULT.get().and_then(|store| store.lock().clone())
}

#[cfg(any(target_os = "ios", target_os = "android"))]
fn get_wgpu_gpus() -> Option<Vec<PeerGpuInfo>> {
    Some(Vec::new())
}

/// In-process GPU detection - fallback when no binary is registered for re-exec
/// (tests, embedders). 3 s timeout: if wgpu hangs (headless server, no driver)
/// it returns `None` so the result is not stored as a permanent absence of
/// cards.
#[cfg(not(any(target_os = "ios", target_os = "android")))]
fn detect_gpus_wgpu() -> Option<Vec<PeerGpuInfo>> {
    let (tx, rx) = std::sync::mpsc::channel();

    std::thread::spawn(move || {
        let _ = tx.send(enumerate_gpus(wgpu::Backends::all()));
    });

    match rx.recv_timeout(Duration::from_secs(3)) {
        Ok(gpus) => Some(gpus),
        Err(_) => {
            warn!("wgpu enumerate_adapters timeout (3s) - GPU detection niedostepne");
            None
        }
    }
}

/// The actual wgpu enumeration - the single place mapping adapters to
/// `PeerGpuInfo`, shared by the process and the probe.
///
/// Deduplication by name - wgpu may return the same GPU on several backends.
#[cfg(not(any(target_os = "ios", target_os = "android")))]
fn enumerate_gpus(backends: wgpu::Backends) -> Vec<PeerGpuInfo> {
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
        backends,
        flags: wgpu::InstanceFlags::default(),
        memory_budget_thresholds: wgpu::MemoryBudgetThresholds::default(),
        backend_options: wgpu::BackendOptions::default(),
        display: None,
    });

    // Collect adapters from every backend - wgpu 29 returns a Future
    let adapters: Vec<wgpu::Adapter> =
        futures::executor::block_on(instance.enumerate_adapters(backends));
    let all_adapters: Vec<wgpu::AdapterInfo> = adapters
        .into_iter()
        .map(|a| a.get_info())
        .filter(|info| info.device_type != wgpu::DeviceType::Cpu)
        .collect();

    // Pick the preferred backend (Vulkan > Metal > DX12 > GL)
    // Every physical GPU is enumerated once per backend,
    // so we take the adapters of one backend - then count = the real GPU count.
    let preferred_backend = [
        wgpu::Backend::Vulkan,
        wgpu::Backend::Metal,
        wgpu::Backend::Dx12,
        wgpu::Backend::Gl,
    ]
    .iter()
    .find(|&&b| all_adapters.iter().any(|a| a.backend == b))
    .copied();

    #[allow(unused_mut)]
    let mut gpus: Vec<PeerGpuInfo> = if let Some(backend) = preferred_backend {
        all_adapters
            .iter()
            .filter(|a| a.backend == backend)
            .map(|info| {
                let clean_name = info
                    .name
                    .split('/')
                    .next()
                    .unwrap_or(&info.name)
                    .trim()
                    .to_string();
                let vendor = infer_vendor(&clean_name);
                PeerGpuInfo {
                    name: clean_name,
                    vram_total_mb: 0,
                    vram_used_mb: 0,
                    usage_percent: 0.0,
                    temperature_c: 0,
                    power_draw_w: None,
                    power_limit_w: None,
                    vendor,
                    pci_bus_id: None,
                    uuid: None,
                    fan_speed_percent: None,
                    pcie_link_gen: None,
                    pcie_link_width: None,
                    pcie_link_gen_current: None,
                    pcie_link_width_current: None,
                    gpu_class: crate::mesh::gpu_class::of_pci_device(info.vendor, info.device),
                }
            })
            .collect()
    } else {
        vec![]
    };

    // A card its driver offers for compute is listed even where no graphics
    // stack shows it (a server without a Vulkan driver): the catalog offers a
    // preset by this list, and the deploy gate reads the driver.
    let listed: Vec<Option<&str>> = gpus.iter().map(|gpu| gpu.gpu_class.as_deref()).collect();
    let unlisted = crate::mesh::gpu_class::unlisted(&listed);
    for class in unlisted {
        gpus.push(PeerGpuInfo {
            name: crate::mesh::gpu_class::display_name(class).to_string(),
            vram_total_mb: 0,
            vram_used_mb: 0,
            usage_percent: 0.0,
            temperature_c: 0,
            power_draw_w: None,
            power_limit_w: None,
            vendor: crate::mesh::peer_store::GpuVendor::Amd,
            pci_bus_id: None,
            uuid: None,
            fan_speed_percent: None,
            pcie_link_gen: None,
            pcie_link_width: None,
            pcie_link_gen_current: None,
            pcie_link_width_current: None,
            gpu_class: Some(class.to_string()),
        });
    }

    // Apple Silicon - VRAM = RAM (unified memory)
    #[cfg(target_os = "macos")]
    {
        let total_ram_mb = {
            let sys = sys().lock();
            sys.total_memory() / (1024 * 1024)
        };
        for gpu in &mut gpus {
            if gpu.vram_total_mb == 0 {
                gpu.vram_total_mb = total_ram_mb;
            }
        }
    }

    gpus
}

// ===== ICD manifest filter (Linux) =====
// Narrow, aimed at the proven case: an NVIDIA manifest without the kernel
// module. Everything else is caught by the process isolation.

#[cfg(target_os = "linux")]
#[derive(Debug, Clone, PartialEq, Eq)]
struct IcdManifest {
    path: std::path::PathBuf,
    library_path: String,
}

#[cfg(target_os = "linux")]
fn is_nvidia_manifest(manifest: &IcdManifest) -> bool {
    manifest
        .library_path
        .to_ascii_lowercase()
        .contains("nvidia")
}

/// Pure: when the NVIDIA kernel driver is loaded we touch nothing; otherwise we
/// drop manifests pointing at an NVIDIA library.
/// Manifests we do not understand are NOT hidden - we have no better source of
/// truth about which cards physically exist.
#[cfg(target_os = "linux")]
fn filter_icd_manifests(
    manifests: &[IcdManifest],
    nvidia_driver_present: bool,
) -> Vec<IcdManifest> {
    if nvidia_driver_present {
        return manifests.to_vec();
    }
    manifests
        .iter()
        .filter(|m| !is_nvidia_manifest(m))
        .cloned()
        .collect()
}

/// `/proc/driver/nvidia/version` exists only when the NVIDIA kernel module is
/// loaded - precisely its absence is what leaves a dead ICD manifest behind.
#[cfg(target_os = "linux")]
fn nvidia_kernel_driver_loaded() -> bool {
    std::path::Path::new("/proc/driver/nvidia/version").exists()
}

#[cfg(target_os = "linux")]
fn load_icd_manifests() -> Vec<IcdManifest> {
    let mut dirs: Vec<std::path::PathBuf> = [
        "/usr/share/vulkan/icd.d",
        "/etc/vulkan/icd.d",
        "/usr/local/share/vulkan/icd.d",
        "/etc/xdg/vulkan/icd.d",
    ]
    .iter()
    .map(std::path::PathBuf::from)
    .collect();
    if let Some(home) = dirs::home_dir() {
        dirs.push(home.join(".local/share/vulkan/icd.d"));
        dirs.push(home.join(".config/vulkan/icd.d"));
    }

    let mut manifests = Vec::new();
    for dir in dirs {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("json") {
                continue;
            }
            let Ok(content) = std::fs::read_to_string(&path) else {
                continue;
            };
            let Ok(json) = serde_json::from_str::<serde_json::Value>(&content) else {
                continue;
            };
            let library_path = match &json["ICD"]["library_path"] {
                serde_json::Value::String(s) => s.clone(),
                // The loader accepts a list of paths; the first one suffices for the filter.
                serde_json::Value::Array(a) => a
                    .iter()
                    .find_map(|v| v.as_str())
                    .unwrap_or_default()
                    .to_string(),
                _ => continue,
            };
            manifests.push(IcdManifest { path, library_path });
        }
    }
    manifests
}

/// Filter plan: `None` when we do not filter (environment set by the user, or
/// nothing to drop), otherwise `(kept, skipped)`.
#[cfg(target_os = "linux")]
fn safe_icd_plan() -> Option<(Vec<IcdManifest>, Vec<IcdManifest>)> {
    // We would overwrite a working user configuration.
    if std::env::var_os("VK_DRIVER_FILES").is_some()
        || std::env::var_os("VK_ICD_FILENAMES").is_some()
    {
        return None;
    }

    let manifests = load_icd_manifests();
    if manifests.is_empty() {
        return None;
    }

    let nvidia_present = nvidia_kernel_driver_loaded();
    let kept = filter_icd_manifests(&manifests, nvidia_present);
    if kept.len() == manifests.len() {
        return None;
    }
    // Since something was dropped, a missing NVIDIA driver was not the reason.
    let skipped = manifests
        .iter()
        .filter(|m| is_nvidia_manifest(m))
        .cloned()
        .collect();
    Some((kept, skipped))
}

/// Sets `VK_DRIVER_FILES`/`VK_ICD_FILENAMES` to the filtered manifest list.
/// Called in the probe before the Vulkan instance is created. When the filter
/// removes everything we set an empty list: the loader then finds no driver at
/// all, which is the correct result ("no usable card") instead of a crash.
#[cfg(target_os = "linux")]
fn apply_safe_icd_filter() {
    let Some((kept, _)) = safe_icd_plan() else {
        return;
    };
    let joined = std::env::join_paths(kept.iter().map(|m| &m.path))
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_default();
    // Older loaders read only VK_ICD_FILENAMES; we set both.
    std::env::set_var("VK_DRIVER_FILES", &joined);
    std::env::set_var("VK_ICD_FILENAMES", &joined);
}

/// Logs the skipped manifests from the parent process, where tracing works - the
/// probe starts without a subscriber, so its own `warn!` would be lost. Without
/// this line a missing NVIDIA card has no explanation in the logs.
#[cfg(target_os = "linux")]
fn log_skipped_icds() {
    let Some((_, skipped)) = safe_icd_plan() else {
        return;
    };
    for manifest in skipped {
        warn!(
            manifest = %manifest.path.display(),
            library = %manifest.library_path,
            "pomijam manifest ICD - sterownik NVIDIA niezaladowany"
        );
    }
}

/// Zwraca przyjazna nazwe lokalnego hosta - jedno zrodlo prawdy dla calego core.
///
/// macOS: czytamy `ComputerName` (to co uzytkownik ustawia w Ustawieniach), bo
/// uniksowy `kern.hostname` przy nieustawionym `scutil --get HostName` bywa
/// wypelniany przez DHCP smieciami (znaki kontrolne, mojibake). Wynik jest
/// cache'owany w `OnceLock`, bo hostname jest staly w trakcie zycia procesu, a
/// nie chcemy spawnowac subprocesu przy kazdym wywolaniu.
///
/// iOS: `hostname` zwraca "localhost", wiec bierzemy nazwe urzadzenia przez FFI.
///
/// Pozostale platformy: standardowy `hostname::get()`.
#[cfg(target_os = "macos")]
pub fn local_hostname() -> String {
    static CACHE: OnceLock<String> = OnceLock::new();
    CACHE
        .get_or_init(|| {
            let computer_name = std::process::Command::new("scutil")
                .args(["--get", "ComputerName"])
                .output()
                .ok()
                .filter(|o| o.status.success())
                .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
                .filter(|s| !s.is_empty());

            computer_name.unwrap_or_else(|| {
                hostname::get()
                    .ok()
                    .and_then(|s| s.into_string().ok())
                    .unwrap_or_else(|| "unknown".to_string())
            })
        })
        .clone()
}

#[cfg(target_os = "ios")]
pub fn local_hostname() -> String {
    // iOS nie ma uniksowego hostname uzytkownika - nazwa urzadzenia idzie przez FFI.
    extern "C" {
        fn tentaflow_get_device_name() -> *mut std::ffi::c_char;
    }
    let ptr = unsafe { tentaflow_get_device_name() };
    if !ptr.is_null() {
        let name = unsafe { std::ffi::CStr::from_ptr(ptr) }
            .to_string_lossy()
            .to_string();
        extern "C" {
            fn free(ptr: *mut std::ffi::c_void);
        }
        unsafe {
            free(ptr as *mut std::ffi::c_void);
        }
        if !name.is_empty() {
            return name;
        }
    }
    hostname::get()
        .ok()
        .and_then(|s| s.into_string().ok())
        .unwrap_or_else(|| "unknown".to_string())
}

#[cfg(not(any(target_os = "macos", target_os = "ios")))]
pub fn local_hostname() -> String {
    hostname::get()
        .ok()
        .and_then(|s| s.into_string().ok())
        .unwrap_or_else(|| "unknown".to_string())
}

/// Wykrywa platforme na ktorej dziala nod
pub fn detect_platform() -> String {
    if cfg!(target_os = "linux") {
        // Android tez raportuje linux - sprawdz obecnosc /system/build.prop
        if std::path::Path::new("/system/build.prop").exists() {
            return "android".to_string();
        }
        "linux".to_string()
    } else if cfg!(target_os = "macos") {
        "macos".to_string()
    } else if cfg!(target_os = "windows") {
        "windows".to_string()
    } else if cfg!(target_os = "ios") {
        "ios".to_string()
    } else if cfg!(target_os = "android") {
        "android".to_string()
    } else {
        "unknown".to_string()
    }
}

/// Zbiera statyczne informacje o nodzie (hostname, OS, CPU count, RAM total, GPU)
/// NIE blokuje na wgpu - jesli wgpu jeszcze nie skonczyl, GPU bedzie puste
/// i uzupelni sie przy nastepnym heartbeat (co 500ms).
pub fn collect_node_info(node_id: &str) -> NodeInfo {
    // Startuj wgpu enumeration w tle (fire-and-forget, nie blokuje)
    start_wgpu_enumeration();

    let hostname = local_hostname();

    // Zbierz dane systemowe - KROTKO trzymaj lock na SYS, potem zwolnij
    let (os_info, cpu_count, ram_total_mb) = {
        let sys = sys().lock();

        #[allow(unused_mut)] // mut potrzebny na iOS/Android
        let mut os_name = System::name().unwrap_or_else(|| "unknown".to_string());
        let os_version = System::os_version().unwrap_or_default();
        let arch = std::env::consts::ARCH;

        // System::name() zwraca "Darwin" zarowno na macOS jak i iOS -
        // na iOS nadpisujemy na "iOS" zeby parse_platform poprawnie rozpoznal platforme
        #[cfg(target_os = "ios")]
        {
            os_name = "iOS".to_string();
        }

        // Analogicznie dla Androida
        #[cfg(target_os = "android")]
        {
            os_name = "Android".to_string();
        }

        let os_info = format!("{} {} ({})", os_name, os_version, arch);
        let cpu_count = sys.cpus().len() as u32;
        let ram_total_mb = sys.total_memory() / (1024 * 1024);
        (os_info, cpu_count, ram_total_mb)
        // SYS lock zwolniony tutaj - PRZED GPU detection
    };

    // GPU - uzyj cache jesli dostepny, jesli nie - puste (wgpu w tle)
    let gpu_info = get_wgpu_gpus().unwrap_or_default();

    // One probe per payload composition, not per gossip turn: the details and
    // the staleness window are in `collect_sandbox_info`. A change during the
    // process lifetime is caught by `spawn_slow_refresh` (at most 60 s).
    // The local answer is always definite; the `None` of the field type is for
    // a peer that stays silent.
    let sandbox = collect_sandbox_info();

    NodeInfo {
        node_id: node_id.to_string(),
        hostname,
        os_info,
        cpu_count,
        ram_total_mb,
        gpu_info,
        gpu_links: local_gpu_links(),
        // Placeholder - this function has no DB access, so the mesh-facing
        // call sites that actually SEND `NodeInfo` to peers (ROADMAP Z12,
        // P2-1) overwrite this with the real settings-backed value right
        // after calling `collect_node_info` (`mesh::pipeline`,
        // `mesh::admin_ops::send_pairing_bootstrap`).
        environment: tentaflow_protocol::environment::NodeEnvironment::default(),
        supports_process_sandbox: Some(sandbox.0),
        process_sandbox_cause: sandbox.1,
        // The gate's own predicate, not `docker info`: the capabilities probe
        // is cached for the process lifetime, so this value cannot go stale
        // behind the create gate - and a peer must never be offered a mode
        // this node's gate would then refuse.
        docker_available: Some(crate::code_studio::container_runtime_available()),
    }
}

/// Inter-GPU topology of this host as mesh wire rows (`a < b`), from the
/// process-cached `nvidia-smi topo` probe. Empty without NVIDIA GPUs.
pub fn local_gpu_links() -> Vec<crate::mesh::peer_store::PeerGpuLink> {
    crate::services::deploy::gpu_topology::host_topology()
        .map(|t| {
            t.pairs()
                .map(
                    |(a, b, link, p2p_ok)| crate::mesh::peer_store::PeerGpuLink {
                        a,
                        b,
                        link: link.as_str().to_string(),
                        p2p_ok,
                    },
                )
                .collect()
        })
        .unwrap_or_default()
}

/// Biezace metryki systemu - CPU usage, RAM used, GPU usage
pub struct CurrentMetrics {
    pub cpu_usage_percent: f32,
    pub ram_used_mb: u64,
    pub gpus: Vec<PeerGpuInfo>,
    pub containers: Vec<PeerContainerInfo>,
    pub networks: Vec<PeerNetworkInfo>,
    pub cpu_temperature_c: Option<f32>,
    pub swap_total_mb: u64,
    pub swap_used_mb: u64,
}

/// Szybkie metryki (CPU/RAM/GPU/sieci) - bezpieczne do wywolywania co 500ms
pub fn collect_fast_metrics() -> CurrentMetrics {
    // KROTKO lockuj SYS - tylko na refresh CPU/RAM/swap, potem zwolnij
    let (cpu_usage, ram_used_mb, swap_total_mb, swap_used_mb) = {
        let mut sys = sys().lock();
        sys.refresh_cpu_usage();
        sys.refresh_memory();
        (
            sys.global_cpu_usage(),
            sys.used_memory() / (1024 * 1024),
            sys.total_swap() / (1024 * 1024),
            sys.used_swap() / (1024 * 1024),
        )
    };

    let cpu_temperature_c = detect_cpu_temperature();
    let gpus = detect_gpus_cached();
    let networks = detect_networks_cached();

    CurrentMetrics {
        cpu_usage_percent: cpu_usage,
        ram_used_mb,
        gpus,
        containers: vec![],
        networks,
        cpu_temperature_c,
        swap_total_mb,
        swap_used_mb,
    }
}

/// Total system RAM in MB, off the shared `sys()` instance - avoids spinning
/// up a second `sysinfo::System` (`services::metrics_export` uses this rather
/// than constructing its own) for a value that barely changes at runtime.
pub fn total_memory_mb() -> u64 {
    let mut sys = sys().lock();
    sys.refresh_memory();
    sys.total_memory() / (1024 * 1024)
}

/// Wolne metryki - kontenery Docker (trwa ~1-2s, wywolywac co 5s)
pub fn collect_docker_containers() -> Vec<PeerContainerInfo> {
    detect_containers()
}

/// Docker server version, or an empty string when the daemon does not answer.
///
/// Availability is NOT probed here: whether this node can run a container
/// workspace is `code_studio::container_runtime_available` - the predicate the
/// create gate and the wire `NodeInfo` both read - and the local peer row
/// carries neither. What is left for the CLI is the version string.
pub fn docker_server_version() -> String {
    std::process::Command::new("docker")
        .args(["version", "--format", "{{.Server.Version}}"])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .unwrap_or_default()
}

/// Whether THIS node can isolate a workspace in `process_sandbox`, and why not
/// when it cannot. The answer travels to peers in `NodeInfo` as this node's own
/// report, so a picker on another node does not have to guess.
///
/// Probed rarely, never per request: on macOS the probe spawns `launchctl`, and
/// `NodeInfo` goes to every trusted peer. The value is therefore tied to the
/// moment the payload is composed (mesh start, pairing bootstrap), and a change
/// during the process lifetime - a GUI session appearing - is broadcast by
/// `spawn_slow_refresh` at most 60 s later.
///
/// The container half of the same question needs no such refresh: its probe is
/// cached for the process lifetime (`egress::node_capabilities`), so
/// `container_runtime_available` cannot drift behind the create gate.
pub fn collect_sandbox_info() -> (
    bool,
    Option<tentaflow_protocol::code_studio::ProcessSandboxCause>,
) {
    match crate::code_studio::process_sandbox::ProcessSandbox::check_available() {
        Ok(()) => (true, None),
        Err(unavailable) => (false, Some(crate::code_studio::sandbox_cause(&unavailable))),
    }
}

// =============================================================================
// GPU - wgpu base + live metryki (nvidia-smi, ioreg)
// =============================================================================

/// Wykrywanie GPU z cache (co najwyzej raz na 2s) - wgpu base + live enrichment
/// Snapshot lokalnego GPU/RAM dla MemoryGuard - sumuje wszystkie GPU w
/// systemie (multi-GPU/laptop iGPU+dGPU) i zwraca w formie:
///   - total: laczne VRAM w MB (na macOS = unified memory = system RAM)
///   - used:  laczne uzycie VRAM w MB
///   - free:  total - used (saturating)
/// Cache 2s przez `detect_gpus_cached`, wiec wywolanie w hot path
/// `MemoryGuard::ensure_loaded` jest tanie. Gdy brak wgpu adapters
/// (CI / headless) zwraca (0, 0, 0) - guard wtedy spadnie do
/// statycznego budzetu z TENTAFLOW_VRAM_BUDGET_MB.
pub fn vram_snapshot_local() -> (u64, u64, u64) {
    let gpus = detect_gpus_cached();
    let total: u64 = gpus.iter().map(|g| g.vram_total_mb).sum();
    let used: u64 = gpus.iter().map(|g| g.vram_used_mb).sum();
    let free = total.saturating_sub(used);
    (total, used, free)
}

/// Per-GPU snapshot - vector w kolejnosci wgpu adapters (idx = identyfikator
/// uzywany przez CUDA_VISIBLE_DEVICES / `--device cuda:N`). Uzywany przez
/// MemoryGuard.ensure_loaded gdy serwis ma GPU affinity (Single/Multi) -
/// guard sprawdza budzet TYLKO dla GPU przypisanych do serwisu, nie sumy.
pub fn vram_snapshot_per_gpu() -> Vec<GpuMemSnapshot> {
    detect_gpus_cached()
        .into_iter()
        .enumerate()
        .map(|(idx, g)| GpuMemSnapshot {
            index: idx,
            name: g.name,
            total_mb: g.vram_total_mb,
            used_mb: g.vram_used_mb,
            free_mb: g.vram_total_mb.saturating_sub(g.vram_used_mb),
        })
        .collect()
}

#[derive(Debug, Clone)]
pub struct GpuMemSnapshot {
    /// Indeks w kolejnosci wgpu - uzywany jako CUDA device id.
    pub index: usize,
    pub name: String,
    pub total_mb: u64,
    pub used_mb: u64,
    pub free_mb: u64,
}

pub fn detect_gpus_cached() -> Vec<PeerGpuInfo> {
    {
        let cache = gpu_cache().lock();
        if cache.0.elapsed() < Duration::from_secs(2) {
            return cache.1.clone();
        }
    }

    let result = detect_gpus_with_live_metrics();

    {
        let mut cache = gpu_cache().lock();
        *cache = (Instant::now(), result.clone());
    }

    result
}

/// Bazowa lista GPU z wgpu + live metryki z platform-specific narzedzi.
/// wgpu daje nazwy GPU (bez duplikatow), nvidia-smi/ioreg daja live metryki.
/// Kolejnosc enrichmentu: NVIDIA -> Windows -> AMD -> Intel -> macOS -> Android -> iOS.
/// nvidia-smi overwrites the cards it lists; the other enrichers fill only cards
/// still without metrics (vram_total_mb == 0).
fn detect_gpus_with_live_metrics() -> Vec<PeerGpuInfo> {
    let mut gpus = get_wgpu_gpus().unwrap_or_default();
    let entries = query_nvidia_smi();

    // Windows - DXGI lists every adapter of every vendor; it stands in while wgpu
    // has not answered yet or sees no adapter.
    #[cfg(target_os = "windows")]
    if gpus.is_empty() {
        gpus = windows_gpus_from_telemetry();
    }

    // Fallback build z nvidia-smi gdy wgpu pusto: typowe na headless Linux/WSL2
    // bez Vulkan ICD - wgpu niczego nie widzi, mimo ze NVIDIA driver dziala.
    // nvidia-smi to userspace tool driver-level i raportuje GPU bez Vulkan.
    if gpus.is_empty() {
        if !entries.is_empty() {
            let system_ram_mb = {
                let sys = sys().lock();
                sys.total_memory() / (1024 * 1024)
            };
            gpus = entries
                .into_iter()
                .map(|e| {
                    // Unified-memory NVIDIA (DGX Spark GB10) raportuje 0 dla VRAM -
                    // wtedy uzywamy RAM systemowego jako pamieci wspoldzielonej.
                    let vram_total = if e.vram_total == 0 {
                        system_ram_mb
                    } else {
                        e.vram_total
                    };
                    PeerGpuInfo {
                        name: e.name,
                        vram_total_mb: vram_total,
                        vram_used_mb: e.vram_used,
                        usage_percent: e.usage,
                        temperature_c: e.temp,
                        power_draw_w: e.power_draw,
                        power_limit_w: e.power_limit,
                        vendor: crate::mesh::peer_store::GpuVendor::Nvidia,
                        pci_bus_id: e.pci_bus_id,
                        uuid: e.uuid,
                        fan_speed_percent: e.fan_speed,
                        pcie_link_gen: e.pcie_gen_max,
                        pcie_link_width: e.pcie_width_max,
                        pcie_link_gen_current: e.pcie_gen_current,
                        pcie_link_width_current: e.pcie_width_current,
                        gpu_class: None,
                    }
                })
                .collect();
        }
    } else {
        // NVIDIA - nvidia-smi (Linux, Windows).
        enrich_nvidia_live(&mut gpus, &entries);
    }

    // Windows - DXGI/PDH for every card nvidia-smi did not cover.
    #[cfg(target_os = "windows")]
    enrich_windows_live(&mut gpus);

    if gpus.is_empty() {
        return gpus;
    }

    // AMD - amd-smi / sysfs (Linux)
    #[cfg(target_os = "linux")]
    enrich_amd_live(&mut gpus);

    // Intel - sysfs hwmon (Linux)
    #[cfg(target_os = "linux")]
    enrich_intel_live(&mut gpus);

    // macOS - ioreg (Apple Silicon)
    #[cfg(target_os = "macos")]
    {
        enrich_macos_live(&mut gpus);
        // IOReport (energy/power) + IOHIDEventSystemClient (temperatury) - bez sudo.
        crate::mesh::macos_gpu_metrics::enrich_macos_thermal_power(&mut gpus);
    }

    // Android - sysfs kgsl/mali/thermal
    #[cfg(target_os = "linux")]
    if detect_platform() == "android" {
        enrich_android_live(&mut gpus);
    }

    // iOS - unified memory
    #[cfg(target_os = "ios")]
    enrich_ios_live(&mut gpus);

    gpus
}

/// Sparsowany rekord z `nvidia-smi --query-gpu=...`. Pure-data: bez zaleznosci
/// od PeerGpuInfo, zeby ten sam parser sluzyl i fallback-buildowi i enrichmentowi.
#[derive(Debug, Clone)]
pub(super) struct NvidiaEntry {
    pub name: String,
    pub vram_total: u64,
    pub vram_used: u64,
    pub usage: f32,
    pub temp: u32,
    pub power_draw: Option<f32>,
    pub power_limit: Option<f32>,
    /// As printed by nvidia-smi ("00000000:82:00.0"), no normalisation.
    pub pci_bus_id: Option<String>,
    pub uuid: Option<String>,
    pub fan_speed: Option<u8>,
    /// Momentary link state - NVIDIA drops idle cards to Gen1, so this is not
    /// a hardware characteristic.
    pub pcie_gen_current: Option<u8>,
    pub pcie_width_current: Option<u8>,
    /// Slot/board capability - what the card can negotiate under load.
    pub pcie_gen_max: Option<u8>,
    pub pcie_width_max: Option<u8>,
}

/// Parser czystego stdoutu z `nvidia-smi --query-gpu=...,--format=csv,noheader,nounits`.
/// Wydzielony zeby byl testowalny bez spawnowania procesu. Tolerujacy: wiersze 5..14 pol,
/// wartosci `[N/A]` (typowe dla unified-memory GB10) traktowane jak 0/None.
pub(super) fn parse_nvidia_smi_output(stdout: &str) -> Vec<NvidiaEntry> {
    stdout
        .lines()
        .filter_map(|line| {
            let parts: Vec<&str> = line.split(',').map(|s| s.trim()).collect();
            if parts.len() < 5 {
                return None;
            }
            // Tolerancja [N/A] - `parse` zawiedzie, dostaniemy 0/None bez paniki.
            Some(NvidiaEntry {
                name: parts[0].to_string(),
                vram_total: parts[1].parse().unwrap_or(0),
                vram_used: parts[2].parse().unwrap_or(0),
                usage: parts[3].parse().unwrap_or(0.0),
                temp: parts[4].parse().unwrap_or(0),
                power_draw: parts.get(5).and_then(|s| s.parse().ok()),
                power_limit: parts.get(6).and_then(|s| s.parse().ok()),
                pci_bus_id: parts
                    .get(7)
                    .filter(|s| !s.is_empty() && !s.starts_with('['))
                    .map(|s| s.to_string()),
                uuid: parts
                    .get(8)
                    .filter(|s| !s.is_empty() && !s.starts_with('['))
                    .map(|s| s.to_string()),
                fan_speed: parts.get(9).and_then(|s| s.parse().ok()),
                pcie_gen_current: parts.get(10).and_then(|s| s.parse().ok()),
                pcie_width_current: parts.get(11).and_then(|s| s.parse().ok()),
                pcie_gen_max: parts.get(12).and_then(|s| s.parse().ok()),
                pcie_width_max: parts.get(13).and_then(|s| s.parse().ok()),
            })
        })
        .collect()
}

/// Wywoluje nvidia-smi i zwraca sparsowane rekordy. Pusty Vec gdy binarka brakuje
/// lub status != 0. Pojedyncze zrodlo prawdy o nvidia-smi w calym module -
/// uzywane zarowno w fallback build (gdy wgpu pusto) jak i w enrichmencie.
pub(super) fn query_nvidia_smi() -> Vec<NvidiaEntry> {
    let output = match std::process::Command::new("nvidia-smi")
        .args([
            "--query-gpu=name,memory.total,memory.used,utilization.gpu,temperature.gpu,power.draw,power.limit,pci.bus_id,uuid,fan.speed,pcie.link.gen.current,pcie.link.width.current,pcie.link.gen.max,pcie.link.width.max",
            "--format=csv,noheader,nounits",
        ])
        .output()
    {
        Ok(o) if o.status.success() => o,
        _ => return Vec::new(),
    };
    let stdout = String::from_utf8_lossy(&output.stdout);
    parse_nvidia_smi_output(&stdout)
}

/// NVIDIA live metryki - nvidia-smi CLI. Wzbogaca istniejace GPU o VRAM, usage, temp.
/// nvidia-smi lists only NVIDIA cards, so a card is matched by name and its
/// ordinal among same-named cards - a positional match would hand an iGPU the
/// numbers of the discrete card on a hybrid host.
fn enrich_nvidia_live(gpus: &mut [PeerGpuInfo], nvidia_entries: &[NvidiaEntry]) {
    if nvidia_entries.is_empty() {
        return;
    }

    let system_ram_mb = {
        let sys = sys().lock();
        sys.total_memory() / (1024 * 1024)
    };

    let mut seen: HashMap<String, usize> = HashMap::new();
    for gpu in gpus.iter_mut() {
        let key = gpu_name_key(&gpu.name);
        let ordinal = seen.entry(key.clone()).or_insert(0);
        let matched = nvidia_entries
            .iter()
            .filter(|nv| gpu_name_key(&nv.name) == key)
            .nth(*ordinal);
        *ordinal += 1;
        if let Some(nv) = matched {
            gpu.vram_total_mb = nv.vram_total;
            gpu.vram_used_mb = nv.vram_used;
            gpu.usage_percent = nv.usage;
            gpu.temperature_c = nv.temp;
            gpu.power_draw_w = nv.power_draw;
            gpu.power_limit_w = nv.power_limit;
            gpu.pci_bus_id = nv.pci_bus_id.clone();
            gpu.uuid = nv.uuid.clone();
            gpu.fan_speed_percent = nv.fan_speed;
            gpu.pcie_link_gen = nv.pcie_gen_max;
            gpu.pcie_link_width = nv.pcie_width_max;
            gpu.pcie_link_gen_current = nv.pcie_gen_current;
            gpu.pcie_link_width_current = nv.pcie_width_current;

            // Unified memory GPU (np. DGX Spark GB10) - nvidia-smi zwraca [N/A] dla VRAM.
            // Wtedy VRAM = RAM systemowy (wspoldzielona pamiec CPU/GPU).
            if gpu.vram_total_mb == 0 {
                gpu.vram_total_mb = system_ram_mb;
            }
        }
    }
}

/// Name as the drivers agree on it: older NVIDIA tools drop the vendor prefix
/// that Vulkan and DXGI keep.
fn gpu_name_key(name: &str) -> String {
    let lower = name.trim().to_ascii_lowercase();
    match lower.strip_prefix("nvidia ") {
        Some(rest) => rest.trim_start().to_string(),
        None => lower,
    }
}

#[cfg(target_os = "windows")]
const BYTES_PER_MB: u64 = 1024 * 1024;

#[cfg(target_os = "windows")]
fn vendor_from_pci_id(vendor_id: u32, name: &str) -> crate::mesh::peer_store::GpuVendor {
    use crate::mesh::peer_store::GpuVendor;
    match vendor_id {
        0x10DE => GpuVendor::Nvidia,
        0x1002 | 0x1022 => GpuVendor::Amd,
        0x8086 => GpuVendor::Intel,
        _ => infer_vendor(name),
    }
}

/// Windows OS accounting fills every card nvidia-smi did not cover (AMD, Intel,
/// NVIDIA without the tool). Matched by name and ordinal, like nvidia-smi.
#[cfg(target_os = "windows")]
fn enrich_windows_live(gpus: &mut [PeerGpuInfo]) {
    let Some(telemetry) = crate::gpu_telemetry::snapshot() else {
        return;
    };
    let mut seen: HashMap<String, usize> = HashMap::new();
    for gpu in gpus.iter_mut() {
        let key = gpu_name_key(&gpu.name);
        let ordinal = seen.entry(key.clone()).or_insert(0);
        let matched = telemetry
            .adapters
            .iter()
            .filter(|a| gpu_name_key(&a.name) == key)
            .nth(*ordinal);
        *ordinal += 1;
        let Some(adapter) = matched else {
            continue;
        };
        if gpu.vram_total_mb > 0 {
            continue;
        }
        gpu.vram_total_mb = adapter.dedicated_total_bytes / BYTES_PER_MB;
        gpu.vram_used_mb = adapter.dedicated_used_bytes.unwrap_or(0) / BYTES_PER_MB;
        gpu.usage_percent = adapter.utilization_percent.unwrap_or(0.0);
    }
}

#[cfg(target_os = "windows")]
fn windows_gpus_from_telemetry() -> Vec<PeerGpuInfo> {
    let Some(telemetry) = crate::gpu_telemetry::snapshot() else {
        return Vec::new();
    };
    telemetry
        .adapters
        .iter()
        .map(|a| PeerGpuInfo {
            name: a.name.trim().to_string(),
            vram_total_mb: a.dedicated_total_bytes / BYTES_PER_MB,
            vram_used_mb: a.dedicated_used_bytes.unwrap_or(0) / BYTES_PER_MB,
            usage_percent: a.utilization_percent.unwrap_or(0.0),
            temperature_c: 0,
            power_draw_w: None,
            power_limit_w: None,
            vendor: vendor_from_pci_id(a.vendor_id, &a.name),
            pci_bus_id: None,
            uuid: None,
            fan_speed_percent: None,
            pcie_link_gen: None,
            pcie_link_width: None,
            pcie_link_gen_current: None,
            pcie_link_width_current: None,
            gpu_class: None,
        })
        .collect()
}

/// macOS live metryki - ioreg dla Apple GPU (usage %, VRAM used)
#[cfg(target_os = "macos")]
fn enrich_macos_live(gpus: &mut [PeerGpuInfo]) {
    if gpus.is_empty() {
        return;
    }

    // Apple Silicon unified memory - VRAM total = RAM total
    let total_ram_mb = {
        let sys = sys().lock();
        sys.total_memory() / (1024 * 1024)
    };

    for gpu in gpus.iter_mut() {
        if gpu.vram_total_mb == 0 {
            gpu.vram_total_mb = total_ram_mb;
        }
    }

    // ioreg - live metryki z IOAccelerator
    let output = match std::process::Command::new("ioreg")
        .args(["-r", "-d", "1", "-c", "IOAccelerator"])
        .output()
    {
        Ok(o) if o.status.success() => o,
        _ => return,
    };

    let stdout = String::from_utf8_lossy(&output.stdout);

    for line in stdout.lines() {
        let trimmed = line.trim();
        if !trimmed.contains("PerformanceStatistics") {
            continue;
        }

        let dict_content = match (trimmed.find('{'), trimmed.rfind('}')) {
            (Some(start), Some(end)) if start < end => &trimmed[start + 1..end],
            _ => continue,
        };

        let gpu = match gpus.first_mut() {
            Some(g) => g,
            None => return,
        };

        for pair in dict_content.split(',') {
            let pair = pair.trim();
            let parts: Vec<&str> = pair.rsplitn(2, '=').collect();
            if parts.len() != 2 {
                continue;
            }
            let value_str = parts[0].trim();
            let key = parts[1].trim().trim_matches('"');

            match key {
                "Device Utilization %" => {
                    if let Ok(v) = value_str.parse::<f32>() {
                        gpu.usage_percent = v;
                    }
                }
                "Renderer Utilization %" => {
                    if gpu.usage_percent == 0.0 {
                        if let Ok(v) = value_str.parse::<f32>() {
                            gpu.usage_percent = v;
                        }
                    }
                }
                "In use system memory" => {
                    if let Ok(v) = value_str.parse::<u64>() {
                        gpu.vram_used_mb = v / (1024 * 1024);
                    }
                }
                _ => {}
            }
        }

        break;
    }
}

// =============================================================================
// GPU enrichment - AMD (Linux: amd-smi / sysfs)
// =============================================================================

/// Pomocnik do odczytu wartosci z sysfs - zwraca None jesli plik nie istnieje lub parse sie nie uda
#[cfg(target_os = "linux")]
fn read_sysfs_value<T: std::str::FromStr>(path: &str) -> Option<T> {
    std::fs::read_to_string(path).ok()?.trim().parse().ok()
}

/// AMD live metryki - amd-smi CLI (modern) z fallbackiem na sysfs.
/// Wzbogaca tylko GPU ktore jeszcze nie maja metryk (nie wzbogacone przez nvidia-smi).
#[cfg(target_os = "linux")]
fn enrich_amd_live(gpus: &mut [PeerGpuInfo]) {
    // Zbierz indeksy GPU AMD ktore jeszcze nie maja metryk
    let amd_indices: Vec<usize> = gpus
        .iter()
        .enumerate()
        .filter(|(_, g)| g.vram_total_mb == 0 && g.usage_percent == 0.0)
        .filter(|(_, g)| {
            let name = g.name.to_lowercase();
            name.contains("amd")
                || name.contains("radeon")
                || name.contains("navi")
                || name.contains("vega")
        })
        .map(|(i, _)| i)
        .collect();

    if amd_indices.is_empty() {
        return;
    }

    // Probuj amd-smi (modern CLI)
    if enrich_amd_from_amdsmi(gpus, &amd_indices) {
        return;
    }

    // Fallback - sysfs
    enrich_amd_from_sysfs(gpus, &amd_indices);
}

/// Probuje wzbogacic AMD GPU przez amd-smi CLI. Zwraca true jesli udalo sie odczytac dane.
#[cfg(target_os = "linux")]
fn enrich_amd_from_amdsmi(gpus: &mut [PeerGpuInfo], amd_indices: &[usize]) -> bool {
    let output = match std::process::Command::new("amd-smi")
        .args(["monitor", "--json"])
        .output()
    {
        Ok(o) if o.status.success() => o,
        _ => return false,
    };

    let stdout = String::from_utf8_lossy(&output.stdout);
    let json: serde_json::Value = match serde_json::from_str(&stdout) {
        Ok(v) => v,
        Err(e) => {
            warn!("amd-smi JSON parse error: {}", e);
            return false;
        }
    };

    // amd-smi monitor --json zwraca tablice GPU
    let gpu_array = match json.as_array() {
        Some(arr) => arr,
        None => return false,
    };

    for (entry_idx, gpu_idx) in amd_indices.iter().enumerate() {
        let entry = match gpu_array.get(entry_idx) {
            Some(e) => e,
            None => break,
        };

        let gpu = &mut gpus[*gpu_idx];

        if let Some(usage) = entry.get("GFX_ACTIVITY").and_then(|v| v.as_f64()) {
            gpu.usage_percent = usage as f32;
        }
        if let Some(vram_total) = entry.get("VRAM_TOTAL").and_then(|v| v.as_u64()) {
            gpu.vram_total_mb = vram_total;
        }
        if let Some(vram_used) = entry.get("VRAM_USED").and_then(|v| v.as_u64()) {
            gpu.vram_used_mb = vram_used;
        }
        if let Some(temp) = entry
            .get("TEMPERATURE_HOTSPOT")
            .and_then(|v| v.as_u64())
            .or_else(|| entry.get("TEMPERATURE_EDGE").and_then(|v| v.as_u64()))
        {
            gpu.temperature_c = temp as u32;
        }
        if let Some(power) = entry.get("POWER").and_then(|v| v.as_f64()) {
            gpu.power_draw_w = Some(power as f32);
        }
    }

    true
}

/// Wzbogaca AMD GPU przez sysfs - /sys/class/drm/card*/device/
#[cfg(target_os = "linux")]
fn enrich_amd_from_sysfs(gpus: &mut [PeerGpuInfo], amd_indices: &[usize]) {
    // Znajdz karty DRM z vendorem AMD (0x1002)
    let mut amd_cards: Vec<String> = Vec::new();
    let drm_dir = match std::fs::read_dir("/sys/class/drm") {
        Ok(d) => d,
        Err(_) => return,
    };

    for entry in drm_dir.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        // Tylko card0, card1, ... (nie card0-HDMI-A-1 itp.)
        if !name.starts_with("card") || name.contains('-') {
            continue;
        }
        let device_path = format!("/sys/class/drm/{}/device", name);
        let vendor_path = format!("{}/vendor", device_path);
        if let Some(vendor) = read_sysfs_value::<String>(&vendor_path) {
            if vendor.trim() == "0x1002" {
                amd_cards.push(device_path);
            }
        }
    }

    amd_cards.sort();

    // Dopasowanie po indeksie - sysfs karty AMD w kolejnosci odpowiadaja GPU AMD w liscie
    for (card_idx, gpu_idx) in amd_indices.iter().enumerate() {
        let device_path = match amd_cards.get(card_idx) {
            Some(p) => p,
            None => break,
        };

        let gpu = &mut gpus[*gpu_idx];

        // Usage %
        if let Some(usage) = read_sysfs_value::<f32>(&format!("{}/gpu_busy_percent", device_path)) {
            gpu.usage_percent = usage;
        }

        // VRAM total/used (bajty -> MB)
        if let Some(vram_total) =
            read_sysfs_value::<u64>(&format!("{}/mem_info_vram_total", device_path))
        {
            gpu.vram_total_mb = vram_total / (1024 * 1024);
        }
        if let Some(vram_used) =
            read_sysfs_value::<u64>(&format!("{}/mem_info_vram_used", device_path))
        {
            gpu.vram_used_mb = vram_used / (1024 * 1024);
        }

        // Temperatura - hwmon/hwmon*/temp1_input (mili-stopnie Celsjusza)
        if let Some(temp) = find_hwmon_value::<u64>(device_path, "temp1_input") {
            gpu.temperature_c = (temp / 1000) as u32;
        }

        // Moc - hwmon/hwmon*/power1_average (mikrowaty)
        if let Some(power_uw) = find_hwmon_value::<u64>(device_path, "power1_average") {
            gpu.power_draw_w = Some(power_uw as f32 / 1_000_000.0);
        }
    }
}

/// Szuka wartosci w hwmon danego urzadzenia - iteruje hwmon*/plik
#[cfg(target_os = "linux")]
fn find_hwmon_value<T: std::str::FromStr>(device_path: &str, filename: &str) -> Option<T> {
    let hwmon_dir = format!("{}/hwmon", device_path);
    let entries = std::fs::read_dir(&hwmon_dir).ok()?;
    for entry in entries.flatten() {
        let path = format!("{}/{}", entry.path().display(), filename);
        if let Some(val) = read_sysfs_value::<T>(&path) {
            return Some(val);
        }
    }
    None
}

// =============================================================================
// GPU enrichment - Intel (Linux: sysfs hwmon)
// =============================================================================

/// Intel live metryki - sysfs hwmon. Intel GPU rzadko udostepnia usage% przez sysfs,
/// wiec wzbogacamy tylko temperature i moc (jesli dostepne).
#[cfg(target_os = "linux")]
fn enrich_intel_live(gpus: &mut [PeerGpuInfo]) {
    // Zbierz indeksy GPU Intel ktore jeszcze nie maja metryk
    let intel_indices: Vec<usize> = gpus
        .iter()
        .enumerate()
        .filter(|(_, g)| g.vram_total_mb == 0 && g.usage_percent == 0.0)
        .filter(|(_, g)| {
            let name = g.name.to_lowercase();
            name.contains("intel")
                || name.contains("iris")
                || name.contains("uhd")
                || name.contains("arc")
        })
        .map(|(i, _)| i)
        .collect();

    if intel_indices.is_empty() {
        return;
    }

    // Znajdz karty DRM z vendorem Intel (0x8086)
    let mut intel_cards: Vec<String> = Vec::new();
    let drm_dir = match std::fs::read_dir("/sys/class/drm") {
        Ok(d) => d,
        Err(_) => return,
    };

    for entry in drm_dir.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        if !name.starts_with("card") || name.contains('-') {
            continue;
        }
        let device_path = format!("/sys/class/drm/{}/device", name);
        let vendor_path = format!("{}/vendor", device_path);
        if let Some(vendor) = read_sysfs_value::<String>(&vendor_path) {
            if vendor.trim() == "0x8086" {
                intel_cards.push(device_path);
            }
        }
    }

    intel_cards.sort();

    for (card_idx, gpu_idx) in intel_indices.iter().enumerate() {
        let device_path = match intel_cards.get(card_idx) {
            Some(p) => p,
            None => break,
        };

        let gpu = &mut gpus[*gpu_idx];

        // Temperatura - hwmon/hwmon*/temp1_input (mili-stopnie)
        if let Some(temp) = find_hwmon_value::<u64>(device_path, "temp1_input") {
            gpu.temperature_c = (temp / 1000) as u32;
        }

        // Moc - hwmon/hwmon*/power1_average (mikrowaty, jesli eksponowane)
        if let Some(power_uw) = find_hwmon_value::<u64>(device_path, "power1_average") {
            gpu.power_draw_w = Some(power_uw as f32 / 1_000_000.0);
        }
    }
}

// =============================================================================
// GPU enrichment - Android (sysfs: Adreno kgsl, Mali, thermal)
// =============================================================================

/// Android live metryki - sysfs dla Qualcomm Adreno i ARM Mali.
/// Sciezki sysfs czesto blokowane przez SELinux na nowszych wersjach Androida.
#[cfg(target_os = "linux")]
fn enrich_android_live(gpus: &mut [PeerGpuInfo]) {
    // Wzbogacaj tylko GPU bez metryk
    let unenriched: Vec<usize> = gpus
        .iter()
        .enumerate()
        .filter(|(_, g)| g.vram_total_mb == 0 && g.usage_percent == 0.0)
        .map(|(i, _)| i)
        .collect();

    if unenriched.is_empty() {
        return;
    }

    // Adreno (Qualcomm) - /sys/class/kgsl/kgsl-3d0/
    let adreno_path = "/sys/class/kgsl/kgsl-3d0";
    let has_adreno = std::path::Path::new(adreno_path).exists();

    if has_adreno {
        if let Some(&gpu_idx) = unenriched.first() {
            let gpu = &mut gpus[gpu_idx];

            // GPU busy - format "X Y", usage = X/Y * 100
            if let Ok(content) = std::fs::read_to_string(format!("{}/gpubusy", adreno_path)) {
                let parts: Vec<&str> = content.trim().split_whitespace().collect();
                if parts.len() >= 2 {
                    if let (Ok(busy), Ok(total)) =
                        (parts[0].parse::<f64>(), parts[1].parse::<f64>())
                    {
                        if total > 0.0 {
                            gpu.usage_percent = (busy / total * 100.0) as f32;
                        }
                    }
                }
            }
        }
    }

    // Mali (ARM) - rozne sciezki w zaleznosci od SoC
    if !has_adreno {
        // Probuj mali utilization
        let mali_paths = [
            "/sys/kernel/gpu/gpu_clock",
            "/sys/devices/platform/mali.0/utilization",
        ];

        if let Some(&gpu_idx) = unenriched.first() {
            let gpu = &mut gpus[gpu_idx];

            for path in &mali_paths {
                if let Ok(content) = std::fs::read_to_string(path) {
                    if path.contains("utilization") {
                        if let Ok(usage) = content.trim().parse::<f32>() {
                            gpu.usage_percent = usage;
                        }
                    }
                    break;
                }
            }
        }
    }

    // Temperatura GPU - skanuj thermal_zone szukajac typu "gpu"
    let gpu_temp = detect_android_gpu_temperature();
    if let Some(temp) = gpu_temp {
        for &gpu_idx in &unenriched {
            if gpus[gpu_idx].temperature_c == 0 {
                gpus[gpu_idx].temperature_c = temp;
            }
        }
    }
}

/// Szuka temperatury GPU w thermal_zone na Androidzie
#[cfg(target_os = "linux")]
fn detect_android_gpu_temperature() -> Option<u32> {
    let thermal_dir = match std::fs::read_dir("/sys/class/thermal") {
        Ok(d) => d,
        Err(_) => return None,
    };

    for entry in thermal_dir.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        if !name.starts_with("thermal_zone") {
            continue;
        }

        let type_path = format!("/sys/class/thermal/{}/type", name);
        if let Ok(zone_type) = std::fs::read_to_string(&type_path) {
            if zone_type.trim().to_lowercase().contains("gpu") {
                let temp_path = format!("/sys/class/thermal/{}/temp", name);
                if let Some(temp_millideg) = read_sysfs_value::<u64>(&temp_path) {
                    return Some((temp_millideg / 1000) as u32);
                }
            }
        }
    }

    None
}

// =============================================================================
// GPU enrichment - iOS (unified memory)
// =============================================================================

/// iOS exposes no GPU usage/temperature/power and wgpu is not built there, so
/// the single unified-memory GPU is added here. Its memory is the app's jetsam
/// limit less the reserve kept for non-model memory, not physical RAM: a model
/// sized to physical RAM gets the app killed long before it fits. Used = this
/// app's whole footprint, so free = what a model may still add.
#[cfg(target_os = "ios")]
fn enrich_ios_live(gpus: &mut Vec<PeerGpuInfo>) {
    if gpus.is_empty() {
        gpus.push(PeerGpuInfo {
            name: "Apple GPU".to_string(),
            vram_total_mb: 0,
            vram_used_mb: 0,
            usage_percent: 0.0,
            temperature_c: 0,
            power_draw_w: None,
            power_limit_w: None,
            vendor: crate::mesh::peer_store::GpuVendor::Apple,
            pci_bus_id: None,
            uuid: None,
            fan_speed_percent: None,
            pcie_link_gen: None,
            pcie_link_width: None,
            pcie_link_gen_current: None,
            pcie_link_width_current: None,
            gpu_class: None,
        });
    }

    let Some(mem) = crate::memory::process_memory() else {
        return;
    };
    for gpu in gpus.iter_mut() {
        gpu.vram_total_mb = mem.model_ceiling_bytes() / (1024 * 1024);
        gpu.vram_used_mb = mem.footprint_bytes / (1024 * 1024);
    }
}

// =============================================================================
// Docker containers
// =============================================================================

fn detect_containers() -> Vec<PeerContainerInfo> {
    let ps_output = match std::process::Command::new("docker")
        .args([
            "ps",
            "-a",
            "--format",
            "{{.ID}}\t{{.Names}}\t{{.Image}}\t{{.Status}}",
        ])
        .output()
    {
        Ok(o) if o.status.success() => o,
        _ => return vec![],
    };

    let stats_output = std::process::Command::new("docker")
        .args([
            "stats",
            "--no-stream",
            "--format",
            "{{.ID}}\t{{.CPUPerc}}\t{{.MemUsage}}",
        ])
        .output()
        .ok();

    let mut stats_map: HashMap<String, (f32, u64, u64)> = HashMap::new();
    if let Some(ref output) = stats_output {
        if output.status.success() {
            let stdout = String::from_utf8_lossy(&output.stdout);
            for line in stdout.lines() {
                let parts: Vec<&str> = line.split('\t').collect();
                if parts.len() >= 3 {
                    let id = parts[0].to_string();
                    let cpu_str = parts[1].trim_end_matches('%');
                    let cpu_percent: f32 = cpu_str.parse().unwrap_or(0.0);
                    let (memory_mb, memory_limit_mb) = parse_mem_usage(parts[2]);
                    stats_map.insert(id, (cpu_percent, memory_mb, memory_limit_mb));
                }
            }
        }
    }

    let ps_stdout = String::from_utf8_lossy(&ps_output.stdout);
    ps_stdout
        .lines()
        .filter_map(|line| {
            let parts: Vec<&str> = line.split('\t').collect();
            if parts.len() >= 4 {
                let id = parts[0].to_string();
                let (cpu_percent, memory_mb, memory_limit_mb) =
                    stats_map.get(&id).copied().unwrap_or((0.0, 0, 0));

                Some(PeerContainerInfo {
                    id,
                    name: parts[1].to_string(),
                    image: parts[2].to_string(),
                    status: parts[3].to_string(),
                    cpu_percent,
                    memory_mb,
                    memory_limit_mb,
                })
            } else {
                None
            }
        })
        .collect()
}

fn parse_mem_usage(s: &str) -> (u64, u64) {
    let parts: Vec<&str> = s.split('/').collect();
    if parts.len() != 2 {
        return (0, 0);
    }
    (
        parse_mem_value(parts[0].trim()),
        parse_mem_value(parts[1].trim()),
    )
}

fn parse_mem_value(s: &str) -> u64 {
    let s = s.trim();
    if let Some(v) = s.strip_suffix("GiB") {
        (v.trim().parse::<f64>().unwrap_or(0.0) * 1024.0) as u64
    } else if let Some(v) = s.strip_suffix("GB") {
        (v.trim().parse::<f64>().unwrap_or(0.0) * 1024.0) as u64
    } else if let Some(v) = s.strip_suffix("MiB") {
        v.trim().parse::<f64>().unwrap_or(0.0) as u64
    } else if let Some(v) = s.strip_suffix("MB") {
        v.trim().parse::<f64>().unwrap_or(0.0) as u64
    } else if let Some(v) = s.strip_suffix("KiB") {
        (v.trim().parse::<f64>().unwrap_or(0.0) / 1024.0) as u64
    } else if let Some(v) = s.strip_suffix("KB") {
        (v.trim().parse::<f64>().unwrap_or(0.0) / 1024.0) as u64
    } else if let Some(v) = s.strip_suffix("B") {
        (v.trim().parse::<f64>().unwrap_or(0.0) / (1024.0 * 1024.0)) as u64
    } else {
        0
    }
}

// =============================================================================
// Temperatura CPU - sysinfo::Components
// =============================================================================

/// Odczytuje temperature CPU z sensorow systemowych.
/// Zwraca srednia temperature sensorow CPU lub None jesli brak danych.
fn detect_cpu_temperature() -> Option<f32> {
    let components = sysinfo::Components::new_with_refreshed_list();
    let mut sum = 0.0f32;
    let mut count = 0u32;
    for c in &components {
        let label = c.label().to_lowercase();
        if label.contains("cpu")
            || label.contains("core")
            || label.contains("package")
            || label.contains("tctl")
            || label.contains("tdie")
        {
            if let Some(temp) = c.temperature() {
                if temp > 0.0 {
                    sum += temp;
                    count += 1;
                }
            }
        }
    }
    if count > 0 {
        Some(sum / count as f32)
    } else {
        None
    }
}

// =============================================================================
// Informacje o interfejsach sieciowych
// =============================================================================

/// Link, MAC, medium, speed and gateway of one interface - read from sysfs on
/// Linux and from `netdev` (IP Helper / getifaddrs + routing) elsewhere.
#[derive(Debug, Clone, Default)]
struct InterfaceDetails {
    link_up: bool,
    mac_address: String,
    interface_type: String,
    speed_mbps: Option<u64>,
    ipv4_gateway: String,
}

#[cfg(target_os = "linux")]
fn interface_details(name: &str) -> InterfaceDetails {
    InterfaceDetails {
        link_up: detect_link_up(name),
        mac_address: detect_mac_address(name),
        interface_type: detect_interface_type(name),
        speed_mbps: detect_link_speed(name),
        ipv4_gateway: detect_gateway(name),
    }
}

/// `netdev` snapshot keyed by the name sysinfo reports: the friendly name on
/// Windows ("Ethernet", "Wi-Fi"), the BSD name elsewhere. Cached, because on
/// Windows one enumeration walks every adapter plus the routing table.
#[cfg(not(target_os = "linux"))]
fn netdev_details() -> HashMap<String, InterfaceDetails> {
    use netdev::interface::{state::OperState, types::InterfaceType};

    static CACHE: OnceLock<Mutex<(Instant, HashMap<String, InterfaceDetails>)>> = OnceLock::new();
    let cache = CACHE
        .get_or_init(|| Mutex::new((Instant::now() - Duration::from_secs(60), HashMap::new())));
    let mut cache = cache.lock();
    if cache.0.elapsed() < Duration::from_secs(5) {
        return cache.1.clone();
    }
    let details: HashMap<String, InterfaceDetails> = netdev::get_interfaces()
        .into_iter()
        .map(|iface| {
            let interface_type = match iface.if_type {
                InterfaceType::Loopback => "loopback",
                InterfaceType::Wireless80211 => "wifi",
                InterfaceType::Tunnel
                | InterfaceType::ProprietaryVirtual
                | InterfaceType::Bridge => "virtual",
                _ if !iface.is_physical() => "virtual",
                _ => "ethernet",
            };
            let speed_bps = iface.receive_speed.max(iface.transmit_speed);
            let details = InterfaceDetails {
                link_up: iface.oper_state == OperState::Up,
                mac_address: iface
                    .mac_addr
                    .filter(|m| *m != netdev::MacAddr::zero())
                    .map(|m| m.to_string())
                    .unwrap_or_default(),
                interface_type: interface_type.to_string(),
                // bits/s; u64::MAX is "unknown" on Windows.
                speed_mbps: speed_bps
                    .filter(|&b| b > 0 && b != u64::MAX)
                    .map(|b| b / 1_000_000),
                ipv4_gateway: iface
                    .gateway
                    .as_ref()
                    .and_then(|g| g.ipv4.first())
                    .map(|ip| ip.to_string())
                    .unwrap_or_default(),
            };
            let key = iface.friendly_name.unwrap_or(iface.name);
            (key, details)
        })
        .collect();
    *cache = (Instant::now(), details.clone());
    details
}

/// Odczytuje stan linku interfejsu sieciowego (Linux: /sys/class/net/{name}/operstate)
#[cfg(target_os = "linux")]
fn detect_link_up(name: &str) -> bool {
    // carrier = fizyczny kabel wpiety (1/0), niezalezny od konfiguracji IP
    let carrier_path = format!("/sys/class/net/{}/carrier", name);
    if let Ok(val) = std::fs::read_to_string(&carrier_path) {
        return val.trim() == "1";
    }
    // Fallback na operstate jesli carrier nie dostepny (np. WiFi)
    let operstate_path = format!("/sys/class/net/{}/operstate", name);
    std::fs::read_to_string(&operstate_path)
        .map(|s| s.trim() == "up")
        .unwrap_or(false)
}

/// Odczytuje adres MAC interfejsu (Linux: /sys/class/net/{name}/address)
#[cfg(target_os = "linux")]
fn detect_mac_address(name: &str) -> String {
    let path = format!("/sys/class/net/{}/address", name);
    std::fs::read_to_string(&path)
        .map(|s| s.trim().to_string())
        .unwrap_or_default()
}

/// Wykrywa typ interfejsu sieciowego
#[cfg(target_os = "linux")]
fn detect_interface_type(name: &str) -> String {
    if name.starts_with("lo") {
        return "loopback".to_string();
    }
    if name.starts_with("docker") || name.starts_with("br-") || name.starts_with("veth") {
        return "virtual".to_string();
    }

    // Thunderbolt
    let subsystem_path = format!("/sys/class/net/{}/device/subsystem", name);
    if let Ok(target) = std::fs::read_link(&subsystem_path) {
        if let Some(s) = target.to_str() {
            if s.contains("thunderbolt") {
                return "thunderbolt".to_string();
            }
        }
    }

    // Wi-Fi
    let wireless_path = format!("/sys/class/net/{}/wireless", name);
    if std::path::Path::new(&wireless_path).exists() {
        return "wifi".to_string();
    }

    "ethernet".to_string()
}

/// Wykrywa sciezke PCIe interfejsu: 0 = CPU path, 1 = GPU path
/// Metoda 1: NUMA node (standardowe serwery z wieloma CPU/GPU)
/// Metoda 2: PCIe domain (Grace-Blackwell SoC: domain 0000=CPU, >0000=GPU)
fn detect_numa_node(name: &str) -> Option<i32> {
    #[cfg(target_os = "linux")]
    {
        // Metoda 1: NUMA node
        let numa_path = format!("/sys/class/net/{}/device/numa_node", name);
        if let Ok(val) = std::fs::read_to_string(&numa_path) {
            let numa: i32 = val.trim().parse().unwrap_or(-1);
            if numa >= 0 {
                return Some(numa);
            }
        }
        // Metoda 2: PCIe domain - TYLKO dla kart Mellanox/NVIDIA (vendor 0x15b3)
        // Domain 0000 = CPU path, domain > 0000 = GPU bridge path
        let vendor_path = format!("/sys/class/net/{}/device/vendor", name);
        let is_mellanox = std::fs::read_to_string(&vendor_path)
            .map(|v| v.trim() == "0x15b3")
            .unwrap_or(false);
        if is_mellanox {
            let device_link = format!("/sys/class/net/{}/device", name);
            if let Ok(target) = std::fs::read_link(&device_link) {
                let target_str = target.to_string_lossy();
                if let Some(pci_addr) = target_str.rsplit('/').next() {
                    if let Some(domain_str) = pci_addr.split(':').next() {
                        if let Ok(domain) = u32::from_str_radix(domain_str, 16) {
                            if domain > 0 {
                                return Some(1); // GPU path
                            } else {
                                return Some(0); // CPU path
                            }
                        }
                    }
                }
            }
        }
        None
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = name;
        None
    }
}

/// Odczytuje predkosc linku w Mbps (Linux: /sys/class/net/{name}/speed)
#[cfg(target_os = "linux")]
fn detect_link_speed(name: &str) -> Option<u64> {
    let path = format!("/sys/class/net/{}/speed", name);
    let speed: i64 = std::fs::read_to_string(&path).ok()?.trim().parse().ok()?;
    (speed > 0).then_some(speed as u64)
}

/// Pobiera WSZYSTKIE adresy IPv4 interfejsu (bridge moze miec wiele adresow)
fn detect_all_ipv4_info(name: &str, nets: &Networks) -> Vec<(String, String)> {
    let mut result = Vec::new();
    for (iface_name, data) in nets.iter() {
        if iface_name == name {
            for net in data.ip_networks() {
                if let IpAddr::V4(v4) = net.addr {
                    let prefix = net.prefix;
                    let mask = if prefix >= 32 {
                        u32::MAX
                    } else {
                        u32::MAX << (32 - prefix)
                    };
                    let netmask = std::net::Ipv4Addr::from(mask);
                    result.push((v4.to_string(), netmask.to_string()));
                }
            }
        }
    }
    result
}

/// Cache bramek domyslnych per interfejs (parsowane z `ip route show`)
#[cfg(target_os = "linux")]
fn gateway_cache() -> &'static Mutex<(Instant, HashMap<String, String>)> {
    static C: OnceLock<Mutex<(Instant, HashMap<String, String>)>> = OnceLock::new();
    C.get_or_init(|| Mutex::new((Instant::now() - Duration::from_secs(120), HashMap::new())))
}

/// Pobiera bramke domyslna dla interfejsu
#[cfg(target_os = "linux")]
fn detect_gateway(name: &str) -> String {
    let mut cache = gateway_cache().lock();
    // Odswiezaj co 30s
    if cache.0.elapsed() > Duration::from_secs(30) {
        let mut gateways = HashMap::new();
        {
            if let Ok(output) = std::process::Command::new("ip")
                .args(["route", "show"])
                .output()
            {
                if output.status.success() {
                    let stdout = String::from_utf8_lossy(&output.stdout);
                    for line in stdout.lines() {
                        // "default via 192.168.1.1 dev eth0 ..."
                        if line.starts_with("default") {
                            let parts: Vec<&str> = line.split_whitespace().collect();
                            if let (Some(via_idx), Some(dev_idx)) = (
                                parts.iter().position(|&p| p == "via"),
                                parts.iter().position(|&p| p == "dev"),
                            ) {
                                if let (Some(gw), Some(dev)) =
                                    (parts.get(via_idx + 1), parts.get(dev_idx + 1))
                                {
                                    gateways.insert(dev.to_string(), gw.to_string());
                                }
                            }
                        }
                    }
                }
            }
        }
        *cache = (Instant::now(), gateways);
    }
    cache.1.get(name).cloned().unwrap_or_default()
}

// =============================================================================
// Sieci - cross-platform przez sysinfo::Networks
// =============================================================================

fn detect_networks() -> Vec<PeerNetworkInfo> {
    let mut nets = networks().lock();
    nets.refresh(false);

    let now = Instant::now();
    let mut prev = net_prev().lock();
    let elapsed_secs = prev.0.elapsed().as_secs_f64();

    let mut current_values: HashMap<String, (u64, u64)> = HashMap::new();
    #[cfg(not(target_os = "linux"))]
    let netdev = netdev_details();

    let results: Vec<PeerNetworkInfo> = nets
        .iter()
        .filter_map(|(name, data)| -> Option<Vec<PeerNetworkInfo>> {
            // Pomijaj loopback i Docker bridge
            if name == "lo"
                || name == "lo0"
                || name.starts_with("docker")
                || name.starts_with("br-")
                || name.starts_with("veth")
            {
                return None;
            }

            let rx = data.total_received();
            let tx = data.total_transmitted();

            current_values.insert(name.to_string(), (rx, tx));

            let (rx_per_sec, tx_per_sec) = if elapsed_secs > 0.01 {
                if let Some(&(prev_rx, prev_tx)) = prev.1.get(name.as_str()) {
                    let drx = rx.saturating_sub(prev_rx) as f64 / elapsed_secs;
                    let dtx = tx.saturating_sub(prev_tx) as f64 / elapsed_secs;
                    (drx as u64, dtx as u64)
                } else {
                    (0, 0)
                }
            } else {
                (0, 0)
            };

            let iface_name = name.to_string();
            #[cfg(target_os = "linux")]
            let details = interface_details(&iface_name);
            #[cfg(not(target_os = "linux"))]
            let details = netdev.get(&iface_name).cloned().unwrap_or_default();
            if details.interface_type == "loopback" {
                return None;
            }
            let InterfaceDetails {
                link_up,
                mac_address,
                interface_type,
                speed_mbps,
                ipv4_gateway,
            } = details;
            let all_ips = detect_all_ipv4_info(&iface_name, &nets);
            let rdma_available =
                crate::mesh::roce_config::rdma_device_for_netdev(&iface_name).is_some();
            let numa_node = detect_numa_node(&iface_name);

            // Jesli interfejs ma wiele IP (np. bridge), tworz osobny wpis per IP
            if all_ips.len() <= 1 {
                let (ipv4_address, ipv4_netmask) = all_ips
                    .into_iter()
                    .next()
                    .unwrap_or((String::new(), String::new()));
                Some(vec![PeerNetworkInfo {
                    name: iface_name,
                    rx_bytes: rx,
                    tx_bytes: tx,
                    rx_bytes_per_sec: rx_per_sec,
                    tx_bytes_per_sec: tx_per_sec,
                    link_up,
                    ipv4_address,
                    ipv4_netmask,
                    ipv4_gateway,
                    mac_address,
                    interface_type,
                    rdma_available,
                    speed_mbps,
                    numa_node,
                }])
            } else {
                Some(
                    all_ips
                        .into_iter()
                        .map(|(ip, mask)| PeerNetworkInfo {
                            name: iface_name.clone(),
                            rx_bytes: rx,
                            tx_bytes: tx,
                            rx_bytes_per_sec: rx_per_sec,
                            tx_bytes_per_sec: tx_per_sec,
                            link_up,
                            ipv4_address: ip,
                            ipv4_netmask: mask,
                            ipv4_gateway: ipv4_gateway.clone(),
                            mac_address: mac_address.clone(),
                            interface_type: interface_type.clone(),
                            rdma_available,
                            speed_mbps,
                            numa_node,
                        })
                        .collect(),
                )
            }
        })
        .flatten()
        .collect();

    prev.0 = now;
    prev.1 = current_values;

    let mut sorted = results;
    sorted.sort_by(|a, b| a.name.cmp(&b.name));
    sorted
}

// =============================================================================
// Lokalne adresy IP - do uzupelniania danych lokalnego noda
// =============================================================================

/// Pobiera lokalne adresy IP z interfejsow sieciowych (bez loopback)
pub fn collect_local_addresses() -> Vec<IpAddr> {
    let mut nets = networks().lock();
    nets.refresh(true);

    let mut addrs: Vec<IpAddr> = Vec::new();
    for (name, data) in nets.iter() {
        if name == "lo" || name == "lo0" {
            continue;
        }
        for net in data.ip_networks() {
            let ip = net.addr;
            if !ip.is_loopback() {
                addrs.push(ip);
            }
        }
    }
    addrs
}

/// Nazwa dystrybucji OS (np. "Arch Linux", "Ubuntu 22.04", "macOS 15.2")
pub fn collect_os_distro() -> String {
    let os_name = System::name().unwrap_or_else(|| "unknown".to_string());
    let os_version = System::os_version().unwrap_or_default();
    let distribution = System::distribution_id();

    // Na Linuxie System::name() zwraca "Linux" - dystrybucja jest w distribution_id()
    #[cfg(target_os = "linux")]
    {
        let long_os_version = System::long_os_version().unwrap_or_default();
        if !long_os_version.is_empty() {
            return long_os_version;
        }
        if !distribution.is_empty() && distribution != "linux" {
            return format!("{} {}", distribution, os_version)
                .trim()
                .to_string();
        }
    }

    let _ = distribution;

    if os_version.is_empty() {
        os_name
    } else {
        format!("{} {}", os_name, os_version)
    }
}

#[cfg(test)]
mod vendor_tests {
    use super::infer_vendor;
    use crate::mesh::peer_store::GpuVendor;

    #[test]
    fn infer_vendor_nvidia() {
        assert_eq!(infer_vendor("NVIDIA GeForce RTX 4090"), GpuVendor::Nvidia);
        assert_eq!(infer_vendor("NVIDIA H100 PCIe"), GpuVendor::Nvidia);
        assert_eq!(infer_vendor("Tesla V100"), GpuVendor::Nvidia);
    }

    #[test]
    fn infer_vendor_amd() {
        assert_eq!(infer_vendor("AMD Radeon RX 7900 XTX"), GpuVendor::Amd);
        assert_eq!(infer_vendor("Radeon Vega 56"), GpuVendor::Amd);
        assert_eq!(infer_vendor("AMD Instinct MI300X"), GpuVendor::Amd);
    }

    #[test]
    fn infer_vendor_intel() {
        assert_eq!(infer_vendor("Intel(R) Arc A770"), GpuVendor::Intel);
        assert_eq!(infer_vendor("Intel UHD Graphics 770"), GpuVendor::Intel);
        assert_eq!(infer_vendor("Intel Iris Xe"), GpuVendor::Intel);
    }

    #[test]
    fn infer_vendor_apple() {
        assert_eq!(infer_vendor("Apple M3 Max"), GpuVendor::Apple);
        assert_eq!(infer_vendor("Apple M1 Pro"), GpuVendor::Apple);
    }

    #[test]
    fn infer_vendor_other() {
        assert_eq!(infer_vendor("Mali-G77"), GpuVendor::Other);
        assert_eq!(infer_vendor("Adreno 660"), GpuVendor::Other);
        assert_eq!(infer_vendor(""), GpuVendor::Other);
    }
}

#[cfg(test)]
mod nvidia_smi_tests {
    use super::parse_nvidia_smi_output;

    #[test]
    fn parses_full_seven_field_line() {
        // Pelna linia: name, vram_total, vram_used, usage, temp, power_draw, power_limit
        let out = "NVIDIA GeForce RTX 4090, 24576, 1024, 35, 62, 250.5, 450.0\n";
        let entries = parse_nvidia_smi_output(out);
        assert_eq!(entries.len(), 1);
        let e = &entries[0];
        assert_eq!(e.name, "NVIDIA GeForce RTX 4090");
        assert_eq!(e.vram_total, 24576);
        assert_eq!(e.vram_used, 1024);
        assert!((e.usage - 35.0).abs() < f32::EPSILON);
        assert_eq!(e.temp, 62);
        assert_eq!(e.power_draw, Some(250.5));
        assert_eq!(e.power_limit, Some(450.0));
    }

    #[test]
    fn parses_identity_and_pcie_fields() {
        // Idle 3090: negotiated Gen1 while the slot is Gen4 x16.
        let out = "NVIDIA GeForce RTX 3090, 24576, 1024, 35, 62, 250.5, 350.0, 00000000:82:00.0, GPU-abc-123, 30, 1, 16, 4, 16\n\
NVIDIA GB10, [N/A], [N/A], 12, 55, [N/A], [N/A], [N/A], GPU-def, [N/A], [N/A], [N/A], [N/A], [N/A]\n";
        let entries = parse_nvidia_smi_output(out);
        assert_eq!(entries.len(), 2);
        let e = &entries[0];
        assert_eq!(e.pci_bus_id.as_deref(), Some("00000000:82:00.0"));
        assert_eq!(e.uuid.as_deref(), Some("GPU-abc-123"));
        assert_eq!(e.fan_speed, Some(30));
        assert_eq!(e.pcie_gen_current, Some(1));
        assert_eq!(e.pcie_width_current, Some(16));
        assert_eq!(e.pcie_gen_max, Some(4));
        assert_eq!(e.pcie_width_max, Some(16));
        let e = &entries[1];
        assert_eq!(e.pci_bus_id, None);
        assert_eq!(e.uuid.as_deref(), Some("GPU-def"));
        assert_eq!(e.fan_speed, None);
        assert_eq!(e.pcie_gen_current, None);
        assert_eq!(e.pcie_width_current, None);
        assert_eq!(e.pcie_gen_max, None);
        assert_eq!(e.pcie_width_max, None);
    }

    #[test]
    fn pcie_max_stays_none_when_driver_omits_or_na_it() {
        // Older drivers print [N/A] for the max columns, or omit them entirely.
        // Neither may be back-filled from the current values.
        let out = "NVIDIA GeForce RTX 3090, 24576, 1024, 35, 62, 250.5, 350.0, 00000000:82:00.0, GPU-abc, 30, 1, 16, [N/A], [N/A]\n\
NVIDIA GeForce RTX 3090, 24576, 1024, 35, 62, 250.5, 350.0, 00000000:83:00.0, GPU-def, 30, 1, 16\n";
        let entries = parse_nvidia_smi_output(out);
        assert_eq!(entries.len(), 2);
        for e in &entries {
            assert_eq!(e.pcie_gen_current, Some(1));
            assert_eq!(e.pcie_width_current, Some(16));
            assert_eq!(e.pcie_gen_max, None);
            assert_eq!(e.pcie_width_max, None);
        }
    }

    #[test]
    fn parses_n_a_vram_as_zero_for_unified_memory_gpu() {
        // DGX Spark GB10: nvidia-smi zwraca [N/A] dla VRAM - fallback do RAM systemu
        // robiony w wyzszej warstwie, parser ma tylko zwrocic 0.
        let out = "NVIDIA GB10, [N/A], [N/A], 12, 55, [N/A], [N/A]\n";
        let entries = parse_nvidia_smi_output(out);
        assert_eq!(entries.len(), 1);
        let e = &entries[0];
        assert_eq!(e.vram_total, 0);
        assert_eq!(e.vram_used, 0);
        assert!((e.usage - 12.0).abs() < f32::EPSILON);
        assert_eq!(e.temp, 55);
        assert_eq!(e.power_draw, None);
        assert_eq!(e.power_limit, None);
    }

    #[test]
    fn empty_output_returns_empty_vec() {
        assert!(parse_nvidia_smi_output("").is_empty());
        assert!(parse_nvidia_smi_output("\n\n").is_empty());
    }

    #[test]
    fn mixed_field_counts_in_same_output() {
        // Linia z 5 polami (stara wersja sterownika, brak power) + linia z 7.
        let out = "\
Tesla V100, 16384, 8192, 88, 72\n\
NVIDIA H100 PCIe, 81920, 40960, 95, 70, 320.0, 400.0\n";
        let entries = parse_nvidia_smi_output(out);
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].name, "Tesla V100");
        assert_eq!(entries[0].power_draw, None);
        assert_eq!(entries[1].name, "NVIDIA H100 PCIe");
        assert_eq!(entries[1].power_draw, Some(320.0));
        assert_eq!(entries[1].power_limit, Some(400.0));
    }

    #[test]
    fn skips_malformed_short_lines() {
        // < 5 pol = nieparsowalna linia, nie wpisujemy do wynikow
        let out = "incomplete, line\nNVIDIA RTX A6000, 49152, 2048, 22, 58\n";
        let entries = parse_nvidia_smi_output(out);
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].name, "NVIDIA RTX A6000");
    }
}

#[cfg(all(test, unix))]
mod gpu_probe_tests {
    use super::run_gpu_probe_child;
    use crate::mesh::peer_store::{GpuVendor, PeerGpuInfo};
    use std::time::Duration;

    fn sample_gpu(name: &str) -> PeerGpuInfo {
        PeerGpuInfo {
            name: name.to_string(),
            vram_total_mb: 32768,
            vram_used_mb: 0,
            usage_percent: 0.0,
            temperature_c: 45,
            power_draw_w: None,
            power_limit_w: None,
            vendor: GpuVendor::Amd,
            pci_bus_id: None,
            uuid: None,
            fan_speed_percent: None,
            pcie_link_gen: None,
            pcie_link_width: None,
            pcie_link_gen_current: None,
            pcie_link_width_current: None,
            gpu_class: None,
        }
    }

    fn sh(script: &str) -> std::process::Command {
        let mut cmd = std::process::Command::new("/bin/sh");
        cmd.arg("-c").arg(script);
        cmd
    }

    #[test]
    fn segfaulting_child_is_isolated_and_yields_no_result() {
        // The probe dies by signal, but the parent survives and returns no result -
        // this scenario (a driver crash) is why the isolation exists.
        let result = run_gpu_probe_child(sh("kill -SEGV $$"), Duration::from_secs(5));
        assert!(result.is_none());
    }

    #[test]
    fn hung_child_is_killed_after_the_deadline() {
        let result = run_gpu_probe_child(sh("exec sleep 60"), Duration::from_millis(200));
        assert!(result.is_none());
    }

    #[test]
    fn valid_json_from_child_is_parsed() {
        let gpus = vec![sample_gpu("AMD Radeon AI PRO R9700")];
        let json = serde_json::to_string(&gpus).unwrap();
        let result = run_gpu_probe_child(sh(&format!("echo '{json}'")), Duration::from_secs(5))
            .expect("poprawny JSON powinien sie sparsowac");
        assert_eq!(result.len(), 1);
        assert_eq!(result[0].name, "AMD Radeon AI PRO R9700");
        assert_eq!(result[0].vendor, GpuVendor::Amd);
    }

    #[test]
    fn garbage_output_is_rejected() {
        let result = run_gpu_probe_child(sh("echo not-json"), Duration::from_secs(5));
        assert!(result.is_none());
    }
}

#[cfg(all(test, target_os = "linux"))]
mod icd_filter_tests {
    use super::{filter_icd_manifests, IcdManifest};

    fn manifest(file: &str, library: &str) -> IcdManifest {
        IcdManifest {
            path: std::path::PathBuf::from(file),
            library_path: library.to_string(),
        }
    }

    #[test]
    fn keeps_everything_when_nvidia_driver_is_loaded() {
        let all = vec![
            manifest("nvidia_icd.json", "libGLX_nvidia.so.0"),
            manifest("radeon_icd.json", "libvulkan_radeon.so"),
        ];
        assert_eq!(filter_icd_manifests(&all, true).len(), 2);
    }

    #[test]
    fn drops_nvidia_manifest_without_driver() {
        let all = vec![
            manifest("nvidia_icd.json", "libGLX_nvidia.so.0"),
            manifest("radeon_icd.json", "libvulkan_radeon.so"),
        ];
        let kept = filter_icd_manifests(&all, false);
        assert_eq!(kept.len(), 1);
        assert_eq!(kept[0].path, std::path::PathBuf::from("radeon_icd.json"));
    }

    #[test]
    fn never_hides_unrecognised_manifests() {
        let all = vec![
            manifest("intel_icd.json", "libvulkan_intel.so"),
            manifest("lvp_icd.json", "libvulkan_lvp.so"),
        ];
        assert_eq!(filter_icd_manifests(&all, false).len(), 2);
    }

    #[test]
    fn stale_nvidia_only_machine_yields_empty_list() {
        // The NVIDIA card is gone, the manifest stayed: no driver = no card, so the
        // probe must enumerate nothing (and must not crash).
        let all = vec![manifest("nvidia_icd.json", "libGLX_nvidia.so.0")];
        assert!(filter_icd_manifests(&all, false).is_empty());
    }
}
