# Build scripts, Windows traps, release and install

**Windows traps** (x86_64 only; `setup.ps1` → `native-libs\build-all.ps1 -Backend cuda|vulkan`
→ `build.ps1 -Edition slim|full -Backend …`, all three editions verified on a clean machine):
- `.gitattributes` forces LF on `*.sh`: with `core.autocrlf=true` Git Bash dies on
  `pipefail\r`. `build-all.ps1` runs the same bash scripts, always through Git for Windows'
  `bin\bash.exe` (a bare `bash` is often WSL's `System32\bash.exe`).
- `.ps1` files carry a UTF-8 BOM: PowerShell 5.1 reads BOM-less files as ANSI and an em dash
  becomes a quote character. `build.ps1` is deliberately NOT an advanced script - with
  `[CmdletBinding]` cargo's `-p` binds to `-PipelineVariable`.
- MSVC comes from vswhere, never from hard-coded paths, within `VISUAL_STUDIO_VERSION_RANGE`
  of `versions.env` (VS 2022, any edition): nvcc 13.3's cudafe++ crashes on MSVC 14.5x of
  Visual Studio 18, which the runner image carries beside it, and that MSVC also rejects
  espeak-ng's `__has_include_next` in sherpa-onnx. Pins are
  capped by their consumers, not by "newest": CUDA ≤ what `cudarc` knows (13.3), WASI SDK =
  what NativeAOT-LLVM expects (29.0), TensorRT 10 because the ORT EP links `nvinfer_10`.
  `cuda.lib` of CUDA 13.3 requests LIBCMT; `/NODEFAULTLIB:libcmt.lib` goes in the whisper DLL
  link and in `tentaflow/build.rs` (a `-sys` crate's link arg never reaches the binary).
- `tentanas-helper`'s executing side (root wrapper, configfs, elastic executor) is `cfg(unix)`;
  the catalog compiles everywhere because core links it on Windows too.
- A full-edition binary needs GStreamer's `bin` on PATH (setup adds it; open a new terminal).
- The native-libs cache defaults to `%SystemDrive%\tentaflow-native`, not a profile path:
  `link.exe` cannot open paths past MAX_PATH (260), and llama.cpp's nested vulkan-shaders-gen
  try-compile adds 165 characters below its build directory, so under `%LOCALAPPDATA%` any
  username longer than ~8 characters failed with LNK1104 on `intermediate.manifest`. The
  default lives in three places that must agree: `common.sh`, `windows.ps1`, `tentaflow-core/build.rs`.
- `setup.ps1` pins `PKG_CONFIG` to the pkg-config-lite it installs. The first `pkg-config` on
  PATH is often another one - GitHub's Windows image carries Strawberry Perl's, which answers
  `--modversion a b c` with the first module only - and `gstreamer-sys` would use it.
- The firewall self-check runs on its own thread: its UAC prompt waits for a human, and the
  listeners must not.
- **Release archives** come from `.github/workflows/build-windows.yml` (called by
  `release.yml`, and run alone when a Windows build input changes on main), which runs the
  developer scripts themselves - `setup.ps1` → `build-all.ps1` → `build.ps1` - so CI proves
  them. `full-cuda13` pairs the CUDA llama.cpp/whisper variant with `--features gpu-vulkan`
  and the CPU ONNX Runtime (`ONNXRUNTIME_GPU=0`, which `build-all.ps1` honours), like the Linux
  CUDA archives. The ZIP is staged by `scripts/release/stage-windows.py`: it closes the DLL
  set over the PE import tables and copies app-local what Windows lacks (Visual C++ runtime
  incl. `VCOMP140` for ggml's OpenMP, cuBLAS + cuBLASLt); an import it cannot place fails the
  job. GStreamer is not bundled: the `full` archives carry `gstreamer.json` (version, official
  URL, SHA-256 from `GSTREAMER_SHA256_WINDOWS_X86_64`) plus `REQUIREMENTS.txt`, and
  `scripts/release/smoke-windows.ps1` starts the extracted archive with only System32 (plus
  GStreamer) on PATH. pdfium and ONNX Runtime are LoadLibrary'd, so no import table names them;
  they are listed explicitly in the staging script.
- **Install / service / update** (`scripts/install/install.ps1`, `uninstall.ps1`) keep the
  install.sh contract: `%ProgramFiles%\TentaFlow\versions\<ver>` behind a `current` NTFS
  junction, config + `install-receipt.json` in `%ProgramData%\TentaFlow`, home in its `data`.
  Windows cannot rename an entry over a directory, so installer AND `update.rs` swap the
  junction by two renames (`current` → `current.old`, `current.new` → `current`, rollback on
  failure) with the service stopped. The installer runs the GStreamer runtime installer from
  `gstreamer.json` (checksum-verified, machine-wide - a virtual account cannot see a per-user
  install). The service `TentaFlow` runs `tentaflow.exe --windows-service` (`windows_host.rs`:
  SCM dispatcher, Stop/Shutdown → graceful shutdown, logs to `data\logs`) as
  `NT SERVICE\TentaFlow`, whose PATH is written to the service's own `Environment` value - the
  SCM keeps its boot-time environment, so a PATH added now reaches it only after a reboot.
  `%ProgramData%\TentaFlow` drops inherited ACLs (a new ProgramData directory lets every user
  read it and create files in it); only config and receipt stay readable to Users. Built-in
  principals go by SID in scripts - their names are localized. `install.ps1` and
  `uninstall.ps1` are the exception to the BOM rule: they run as `irm … | iex`, and Windows
  PowerShell 5.1 reads a leading U+FEFF as part of the first command name, so they stay
  ASCII-only WITHOUT a BOM (`install-windows.yml` runs them exactly that way, in 5.1).
  Every native call whose stderr the scripts drop goes through `Invoke-Native`: 5.1 turns a
  redirected stderr line into an error record, and `$ErrorActionPreference = 'Stop'` makes it
  fatal even when the tool exits 0.

## Release, install and update

Wersja wydania pochodzi z `[workspace.package].version` w głównym `Cargo.toml`;
pakiet `tentaflow` ją dziedziczy. Skrypty odczytują ją przez
`python3 scripts/workspace-version.py --package`. Przed uruchomieniem
`scripts/release.sh` przygotuj i skomituj sekcję danej wersji w `CHANGELOG.md`.
Skrypt aktualizuje root manifest i lockfile, a następnie tworzy tag i wysyła
zmiany; nie generuje pustych notatek wydania ani nie uruchamia edytora.

`.github/workflows/release.yml` builds on **ubuntu-22.04**, not `ubuntu-latest`: the glibc a
binary links against is the floor for every machine that installs it (22.04 → 2.35; 24.04 would
demand 2.39 and lock out Debian 12). `install.sh` refuses to install below that floor
(glibc 2.35 / GLIBCXX 3.4.30) instead of leaving an unrunnable service enabled.

Three pieces share ONE contract and must change together:

- asset name `tentaflow-<tag>-<target>-<edition>.tar.gz` (+ `.sha256`) - produced by
  release.yml, consumed by `install.sh` and `tentaflow/src/update.rs`;
- layout `<prefix>/versions/<ver>` behind a `current` symlink, swapped by rename (never
  unlink-then-link) - an update replaces the WHOLE version directory, because the binary and
  its bundled `libwhisper_tf.so` / `libzvec_c_api.so` are only valid together;
- `install-receipt.json` (`receipt.rs`) - field names are the wire contract with the installer;
  renaming one silently degrades every installed binary to the no-receipt path.

The config is written by `tentaflow init-config`, never composed in shell: `NodeConfig` has
sections without `serde(default)`, so a partial TOML fails to parse. `--bind` pins all THREE
listeners (openai_api, quic, health_check_bind) - the health endpoint answers without auth and
must not stay on 0.0.0.0 when the API moved to loopback.

The version resolver reads `/releases`, not `/releases/latest`, which hides pre-releases (every
tag so far is `-alpha`); a pre-release sorts BELOW the same version without one, or `update`
would offer a downgrade. A missing or mismatched checksum is fatal in both paths.

macOS (Apple Silicon) installs the same way but through launchd, and the daemon
goes to `/Library/LaunchDaemons` - a LaunchAgent waits for a login, which a server
cannot depend on. Layout there is `/usr/local/{tentaflow,etc/tentaflow,var/tentaflow}`
and the daemon runs as the installing user (`SUDO_USER`), because macOS has no
service-account convention worth inventing. There is NO macOS slim edition: the MLX
engines come from a `[target.'cfg(target_os = "macos")']` dependency block that
`--no-default-features` does not switch off, so a slim macOS build would ship the
same engines under a name that promises none.

Wybór edycji instalatora wymaga jawnego `full` lub `slim`: `curl | sh` czyta
odpowiedź z `/dev/tty`, pusty Enter ponawia pytanie, a EOF przerywa instalację.
Bez terminala wymagane jest `TENTAFLOW_EDITION` ustawione dla procesu `sh`;
niepoprawna wartość przerywa instalację przed zmianami systemu. macOS wymaga
potwierdzenia `full` i odrzuca `slim`. Test regresji
`python3 scripts/ci-local/test-install-choice.py` wykonuje pełny skrypt przez
potok z prawdziwym PTY i bez terminala, bez instalowania pakietów i pobierania.
Instalator generuje nową konfigurację przez `init-config` z domyślnie włączonym
mesh; nie przekazuje `--no-mesh` i nie nadpisuje istniejącej konfiguracji.
`install.sh` domyślnie ustawia bind `0.0.0.0:8090`. Reguły aktywnych UFW/firewalld
w instalacji systemowej Linuxa wynikają z zapisanych `[protocols.openai_api]`
`enabled`/`bind` (TCP) oraz `[mesh]` `enabled`/`port` (UDP). Nie włącza zapory;
macOS, instalacja użytkownika i nierozpoznany format konfiguracji wymagają
ręcznej konfiguracji reguł. Istniejący loopback pozostaje zachowany z ostrzeżeniem.
Lista `MeshNodeList` obejmuje lokalny węzeł, lokalne wykrycie mDNS oraz
aktywny trust w lokalnym `MeshSecurity`. `is_lan_discovered` nie jest
odtwarzane z gossip ani kontaktów i znika po usunięciu peera. Sam transport
relay lub wpis w rejestrze nie daje widoczności w UI; relay pozostaje
dostępny w tle dla połączeń znanych węzłów, bez globalnej enumeracji urządzeń.
Zaufanie propagowane przez `TrustedKeysSync` nadal jest uznawane: parowania
A–B i A–C po synchronizacji kluczy zapewniają także zaufanie B–C. Widoczność
nie wymaga `approved_by` wskazującego lokalny węzeł.

Local verification without burning CI: `scripts/ci-local/native-libs-in-docker.sh`,
`build-release-in-docker.sh`, and `test-install.sh <archive> [ubuntu:22.04|debian:12|fedora:41|archlinux|all]`,
which runs the installer under real systemd - "starts with the system" cannot be tested without
it. In CI the `verify` job does the same on the runner and gates `publish`.
