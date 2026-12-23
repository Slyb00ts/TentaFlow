// =============================================================================
// Plik: meeting/native.rs
// Opis: Subprocess spawner dla teams-bota w trybie native (bez Dockera).
//       Uruchamia binarke `tentaflow-meeting` (zbudowana razem z `tentaflow`
//       przez build.rs) z env-em analogicznym do entry-pointu kontenera.
//       Kazdy subprocess ma nadzorce, ktory trzyma `Child`: na leave wysyla
//       SIGTERM (graceful - bot kliknie Leave w Teams) i czeka na exit, a gdy
//       bot skonczy sie sam (koniec rozmowy, awaria), zamyka jego sesje.
// =============================================================================

use anyhow::{anyhow, Context, Result};
use std::collections::HashMap;
use std::sync::OnceLock;
use tokio::process::{Child, Command};
use tentaflow_protocol::HearingModel;
use tokio::sync::{oneshot, Mutex};
use tracing::{info, warn};

use super::container_name;
use super::hearing::{self, Ears};
use super::port_pool::NativeAllocatedPorts;

/// Parametry startu subprocesu - analogiczne do `container::SpawnRequest`,
/// ale z `bridge_port` (Docker tego nie potrzebuje, ma stale 9999 w kontenerze).
#[derive(Debug, Clone)]
pub struct SpawnRequest {
    pub session_id: i64,
    pub meeting_url: String,
    pub meeting_key: String,
    pub ports: NativeAllocatedPorts,
    pub secret_key_hex: String,
    pub bot_name: String,
    pub assistant: String,
    pub summarization_alias: String,
    pub respond_enabled: bool,
    pub nemotron_mlx: bool,
}

/// Wynik spawn - PID subprocesu (do logowania) + nazwa "kontenera" zgodna
/// z konwencja `meeting-bot-<session_id>` (uzywana w GUI / DB).
#[derive(Debug, Clone)]
pub struct SpawnOutcome {
    pub pid: u32,
    pub container_name: String,
}

/// Handle of a running bot: asks its supervisor to stop it and is answered
/// once the process is gone.
struct RunningBot {
    stop_tx: oneshot::Sender<oneshot::Sender<()>>,
}

/// Running bots per session. Whoever removes an entry owns the session's
/// end: `stop` (a leave) or the supervisor (the bot exited by itself) - never
/// both, so a session is finalized exactly once.
static REGISTRY: OnceLock<Mutex<HashMap<i64, RunningBot>>> = OnceLock::new();

fn registry() -> &'static Mutex<HashMap<i64, RunningBot>> {
    REGISTRY.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Leave room for an in-flight summary and the final batch after hangup.
const STOP_GRACE: std::time::Duration = std::time::Duration::from_secs(135);

/// Lokalizuje binarke `tentaflow-meeting` obok `tentaflow`. Zgodnie z konwencja
/// `tentaflow/build.rs` kopiuje ja do `target/<profile>/`. Po `cargo install`
/// laduje obok pliku binary tentaflow.
fn locate_meeting_binary() -> Result<std::path::PathBuf> {
    let bin_name = if cfg!(target_os = "windows") {
        "tentaflow-meeting.exe"
    } else {
        "tentaflow-meeting"
    };
    let exe = std::env::current_exe().context("std::env::current_exe()")?;
    let dir = exe
        .parent()
        .ok_or_else(|| anyhow!("brak katalogu nadrzędnego dla bieżącej binarki"))?;
    let candidate = dir.join(bin_name);
    if candidate.is_file() {
        return Ok(candidate);
    }
    // Fallback: PATH (jesli user zainstalowal recznie)
    if let Some(found) = which_in_path(bin_name) {
        return Ok(found);
    }
    Err(anyhow!(
        "Nie znaleziono binarki {} obok tentaflow ani w PATH. \
         Zbuduj projekt 'cargo build --release' żeby `tentaflow/build.rs` \
         skompilował sidecar.",
        bin_name
    ))
}

/// Provisioning safety net: gdy deploy nie utrwalil sciezki do Chromium
/// (np. teams-bot byl deployed ze starego buildu, albo Chromium zostal
/// odinstalowany od deployu), wolamy provisioner przed spawnem. Blad jest
/// logowany ale nie blokuje spawn - bot wtedy sam zwroci czytelny error
/// 'Nie znaleziono Chromium/Chrome'.
async fn ensure_chromium_for_spawn() -> Option<String> {
    use std::sync::Arc;
    let log: crate::deploy::python_venv::LogSink = Arc::new(|line: &str| {
        info!(target = "chromium", "{}", line);
    });
    match crate::deploy::chromium_provisioner::ensure_chromium(&log).await {
        Ok(path) => Some(path.to_string_lossy().into_owned()),
        Err(e) => {
            warn!(
                "chromium provisioner spawn-time fallback nieudany: {}. \
                 Bot uzyje wlasnego find_chromium_executable.",
                e
            );
            None
        }
    }
}

fn which_in_path(name: &str) -> Option<std::path::PathBuf> {
    let path_var = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path_var) {
        let candidate = dir.join(name);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

/// Spawnuje sidecar bota jako subprocess. Env-y odpowiadaja kontraktowi
/// kontenera Docker (`MeetingConfig::from_env`). Stdout/stderr propagowane
/// do logow tentaflow. `on_exit` runs when the bot ends without being stopped
/// (the call ended, Teams dropped it, it crashed).
pub async fn spawn(
    req: &SpawnRequest,
    on_exit: impl FnOnce() + Send + 'static,
) -> Result<SpawnOutcome> {
    let bin = locate_meeting_binary()?;
    let name = container_name(req.session_id);

    // Last-resort safety net: jesli deploy chromium_provisioner z jakiegos
    // powodu nie zostawil systemowego/cached Chrome, wykryjmy to TUTAJ i
    // pobierzmy go zanim spawnujemy bota - meeting nie wystartuje bez
    // przegladarki, a bot nie potrafi pobierac sam.
    let chromium_env = ensure_chromium_for_spawn().await;

    // Bez `--config` - bot uzyje default `meeting.toml` ktory nie istnieje w
    // cwd subprocesu, wiec zalanduje w `from_env()`. Wszystkie potrzebne
    // wartosci podajemy jako env (kontrakt 1:1 z Dockerem, gdzie tez nie ma
    // pliku konfig - env-only).
    let mut cmd = Command::new(&bin);
    cmd.env_remove("TENTAFLOW_NEMOTRON_MLX");
    let mut recognizer = None;
    if req.nemotron_mlx {
        let path = crate::paths::models_root()
            .join("engine-assets/teams-bot")
            .join(HearingModel::Recognizer.name());
        anyhow::ensure!(
            cfg!(all(target_os = "macos", target_arch = "aarch64"))
                && path.join("model.safetensors").is_file(),
            "Nemotron MLX requires Apple Silicon and installed weights in {}", path.display()
        );
        cmd.env("TENTAFLOW_NEMOTRON_MLX", &path);
        recognizer = Some(path);
    }
    if let Some(chrome) = chromium_env {
        cmd.env("TENTAFLOW_CHROMIUM_PATH", chrome);
    }
    cmd.env("MEETING_URL", &req.meeting_url)
        .env("MEETING_ID", &req.meeting_key)
        .env("BOT_SECRET_KEY_HEX", &req.secret_key_hex)
        .env("BOT_NAME", &req.bot_name)
        .env("TENTAFLOW_ASSISTANT", &req.assistant)
        .env("SUMMARIZATION_ALIAS", &req.summarization_alias)
        .env(
            "RESPOND_ENABLED",
            if req.respond_enabled { "true" } else { "false" },
        )
        .env("TRANSPORT_PORT", req.ports.quic.to_string())
        .env("TENTAFLOW_BRIDGE_PORT", req.ports.bridge.to_string())
        // Native = host network namespace, broadcast mDNS i DHT bylby widoczny
        // w mesh routera - wylaczamy zeby bot nie pojawil sie jako kandydat
        // do parowania.
        .env("ENABLE_LAN_DISCOVERY", "false")
        .env("ENABLE_DHT_DISCOVERY", "false")
        .stdout(std::process::Stdio::inherit())
        .stderr(std::process::Stdio::inherit())
        .kill_on_drop(false);

    // Sciezki modeli (VAD_MODEL_PATH) wprost z manifestu - ten sam plik na
    // hoscie, ktory kontenerowy wariant montuje pod `mount_path`. Bez pliku bot
    // nie wystartuje, wiec mowimy o tym tutaj.
    let manifest = super::container::bot_manifest()?;
    crate::services::deploy::required_assets::verify_present(manifest)
        .map_err(|e| anyhow!("Meeting Bot: {}", e))?;
    for (key, value) in crate::services::deploy::required_assets::asset_env(manifest, false) {
        cmd.env(key, value);
    }

    hearing::expect(&req.meeting_key, Ears::measure(recognizer).await?);
    let child = cmd
        .spawn()
        .with_context(|| format!("spawn subprocess {}", bin.display()))?;
    let pid = child.id().ok_or_else(|| anyhow!("subprocess nie ma PID"))?;

    info!(
        session = req.session_id,
        pid,
        bin = %bin.display(),
        "Meeting Bot subprocess spawned (native)"
    );

    let (stop_tx, stop_rx) = oneshot::channel();
    registry()
        .lock()
        .await
        .insert(req.session_id, RunningBot { stop_tx });
    tokio::spawn(supervise(req.session_id, child, stop_rx, on_exit));
    Ok(SpawnOutcome {
        pid,
        container_name: name,
    })
}

/// Owns the bot process until it ends, either on request or by itself.
async fn supervise(
    session_id: i64,
    mut child: Child,
    stop_rx: oneshot::Receiver<oneshot::Sender<()>>,
    on_exit: impl FnOnce() + Send + 'static,
) {
    tokio::select! {
        status = child.wait() => {
            // An entry still in the registry means nobody asked for this exit.
            let unrequested = registry().lock().await.remove(&session_id).is_some();
            match status {
                Ok(status) => info!(session = session_id, ?status, "Meeting Bot subprocess zakonczyl sie sam"),
                Err(e) => warn!(session = session_id, "wait subprocess: {}", e),
            }
            if unrequested {
                on_exit();
            }
        }
        Ok(done) = stop_rx => {
            terminate(session_id, &mut child).await;
            let _ = done.send(());
        }
    }
}

/// SIGTERM on unix (the bot hangs up in Teams and closes Chromium), then a
/// kill after `STOP_GRACE`. Windows has no SIGTERM: kill right away.
async fn terminate(session_id: i64, child: &mut Child) {
    #[cfg(unix)]
    if let Some(pid) = child.id() {
        unsafe {
            libc::kill(pid as i32, libc::SIGTERM);
        }
    }
    #[cfg(not(unix))]
    let _ = child.start_kill();

    match tokio::time::timeout(STOP_GRACE, child.wait()).await {
        Ok(Ok(status)) => info!(session = session_id, ?status, "Meeting Bot subprocess zakonczony"),
        Ok(Err(e)) => warn!(session = session_id, "wait subprocess: {}", e),
        Err(_) => {
            warn!(session = session_id, "timeout {:?} - wymuszam kill", STOP_GRACE);
            let _ = child.kill().await;
        }
    }
}

/// Stops the bot of a session and waits until the process is gone. A bot
/// that already exited by itself is a no-op (its supervisor ended the session).
pub async fn stop(session_id: i64) -> Result<()> {
    let Some(bot) = registry().lock().await.remove(&session_id) else {
        return Ok(());
    };
    let (done_tx, done_rx) = oneshot::channel();
    if bot.stop_tx.send(done_tx).is_ok() {
        let _ = done_rx.await;
    }
    Ok(())
}

/// Sprzata wiszace subprocessy po unclean shutdown. Uzywane przy starcie
/// MeetingManagera. Iteruje przez aktywne sesje w DB i jesli ktoras nie
/// jest w naszym rejestrze, oznacza ja jako ended (proces juz nie istnieje
/// po restarcie tentaflow).
pub async fn cleanup_stale() -> Result<()> {
    // OnceLock + restart procesu = pusty rejestr, wiec nic do robienia tutaj.
    // MeetingManager::cleanup_on_startup zostawia DB w czystym stanie sam.
    Ok(())
}
