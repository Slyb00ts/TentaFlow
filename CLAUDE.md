# CLAUDE.md

Guidance for Claude Code (claude.ai/code) working in this repo. This file holds **invariants,
traps and rules** - not change history. Measurements, plans and phase reports live in `docs/`
and `tentaflow-infer/docs/`.

## Build & Run

Główny `Cargo.toml` definiuje jeden workspace wszystkich własnych pakietów.
Wersje i źródła zależności, patche oraz profile należą wyłącznie do korzenia;
manifesty dzieci używają `workspace = true`. Jeden root `Cargo.lock` jest
wersjonowany. `default-members = ["tentaflow"]` wybiera aplikację przy buildzie
z korzenia. Pakiety platformowe budujemy osobno przez `-p` i odpowiedni target.

```bash
# Kompilacja aplikacji z retencją cache na Linux i macOS.
./scripts/build.sh --profile release-fast

# Biblioteka i wybrane testy z tego samego workspace.
./scripts/build.sh build -p tentaflow-core
./scripts/build.sh test -p tentaflow-core --lib

# Przygotowanie targetów WASM i wasm-bindgen CLI w wersji z root Cargo.toml.
./scripts/setup.sh

# Uruchomienie skompilowanej aplikacji.
./target_shared/release-fast/tentaflow --config config.toml
```

Na Windows odpowiednikami są `scripts\setup.ps1`, `scripts\native-libs\build-all.ps1`
(`-Backend cuda|vulkan|cpu`, `-Edition slim`) i `scripts\build.ps1`
(`-Edition slim|full -Backend cpu|cuda|vulkan`). Wersje bibliotek i toolchainów
są wyłącznie w `scripts/versions.env`.
Zwykłe `cargo build -p tentaflow` także korzysta ze wspólnego workspace,
jednak automatyczna retencja działa przez wrapper. `release` używa ThinLTO,
`release-fast` wyłącza LTO i włącza incremental, a `release-wasm` optymalizuje rozmiar. Kompilacje
WASM wywoływane z `build.rs` mają osobny target, aby nie blokowały rodzica.
Generatory zasobów muszą dawać deterministyczne bajty i zapisywać wynik tylko
przy zmianie treści. Nie należy obserwować całego katalogu wyników Cargo;
kopiowane binarki zachowują mtime, gdy ich zawartość się nie zmieniła.

Git przechowuje główny `Cargo.lock`, ale nie wyniki wasm-bindgen
`www/js/{protocol/wasm_glue*,voxel/voxel_glue*,quantum/quantum_glue*,sdk-runtime/ui_validate_glue*}` ani
`www/js/generated/`. Są generowane lokalnie przez build; walidator workspace
sprawdza indeks Git i odrzuca ich ponowne dodanie, również przez `git add -f`.

`python3 scripts/check-cargo-workspace.py` egzekwuje te zasady dla wszystkich
własnych pakietów, w tym addonów z `tentaflow-core/addons/`. Szczegóły retencji,
opcjonalnego sccache i audytu:
[docs/build-performance.md](docs/build-performance.md) oraz
[docs/cargo-dependencies-audit.md](docs/cargo-dependencies-audit.md).

Outlook, SharePoint RAG i Teams znajdują się w `tentaflow-core/addons/`
i są jawnymi członkami workspace. Usunięto addon WASM `teams-bot`; natywny
Meeting Bot w `tentaflow-containers/agents/native/teams-bot/` pozostaje
osobnym, aktywnym pakietem `tentaflow-teams-bot`.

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

**Host telemetry on Windows.** `tentaflow-core/src/gpu_telemetry/` is the ONE source of GPU
numbers there (DXGI for adapters, VRAM totals and LUIDs; PDH for dedicated usage and engine
utilization, sampled at 1 Hz by a background thread), and node metrics, the service VRAM hint
and the profiler's `windows.pdh.gpu` all read it - a profile and the dashboard cannot disagree
about one card. nvidia-smi stays the source for NVIDIA temperature/power/UUID, but per-process
memory there is `[N/A]` under WDDM, so a row without a parsable number is DROPPED instead of
counted as 0. Adapter utilization = the busiest engine (summed over processes), like Task
Manager; a card is matched to a tool's row by NAME + ordinal, never by index - a positional
match hands an iGPU the discrete card's numbers.

- **Every PDH counter goes through `PdhAddEnglishCounterW`** (`pdh_sys::add_english_counter`)
  with a `(*)` instance and `instances_double`/`instances_large`. `PdhAddCounterW` and
  `PdhEnumObjectItemsW` take names in the UI language, so `\PhysicalDisk(…)` silently finds
  nothing on a Polish or German Windows - the collector then reports no samples at all.
  Wildcards also pick up disks and processes that appear mid-session.
- **Interface details are per-platform.** Linux reads `/sys/class/net` + `ip route`; every other
  platform takes link state, MAC, medium, speed and gateway from `netdev` (already a dependency),
  keyed by the name sysinfo reports - the friendly name on Windows, the BSD name on macOS.
  Without it Windows showed every NIC as down with an empty MAC.

**macOS trap.** macOS 26+ (Xcode 26) split the Metal compiler into a separate component.
Without it `xcodebuild` builds a broken `mlx.metallib` and EVERY MLX model returns gibberish
(wrong GPU logits) with no build error. `setup.sh` installs it; `tentaflow/build.rs` fails
loudly if missing. Fix: `xcodebuild -downloadComponent MetalToolchain` + drop the stale
metallib (`rm -rf tentaflow-desktop/macos/swift/MLXBridge/build-xcode`). MLXBridge builds via
`xcodebuild -skipMacroValidation -skipPackagePluginValidation` (SwiftPM CLI can't compile Metal
shaders; mlx-swift's `CudaBuild` plugin is refused unless trusted).
The Swift bridges (MLXBridge, KokoroBridge) and the iOS app need min macOS/iOS **26.4**: the
pinned mlx-swift fork calls `Logger.isEnabled(type:)` unguarded, which SDKs from 26.4 on mark
26.4+, so a lower target fails to compile the `MLX` package target and `build.rs` ships a binary
WITHOUT MLX (only a warning). Neither a package's `platforms` nor an app target's deployment
target raises a SwiftPM dependency's target; only an xcodebuild build setting does. `build.rs`
and the Swift step of `release.yml` pass `MACOSX_DEPLOYMENT_TARGET=26.4`; the iOS app has no
build script, so it builds only with `xcodebuild ... IPHONEOS_DEPLOYMENT_TARGET=26.4` (Xcode's
Build button fails on `Logging.swift`). Keep these, the `platforms` fields, the iOS project and
its `Info.plist` `MinimumOSVersion` equal. Lowering it needs an mlx-swift pin carrying the
upstream logging fix (#493).

**iOS memory ceiling.** iOS kills the app (jetsam) at a per-app limit far below physical RAM.
Every iOS memory budget comes from ONE helper, `memory::process_memory()` (`TASK_VM_INFO`
`phys_footprint` + `os_proc_available_memory()`). Models may use the limit less
`JETSAM_RESERVE_BYTES` (`model_ceiling_bytes`), because core, SQLite, TLS and the Metal driver
share the same footprint: the single "Apple GPU" that `enrich_ios_live` reports carries that
ceiling as `vram_total_mb` and the whole footprint as `vram_used_mb`, so free = what a model
may still add (MemoryGuard and the deploy wizard's MLX default size from it). `mlx_swift_bridge`
caps `memory_budget_mb` at MLX's own share - the footprint its model load added - plus that
headroom, never at the whole limit. `ram_total_mb` stays physical RAM - device info, never a
budget. The
app target signs with `TentaFlowAI.entitlements` (increased-memory-limit +
extended-virtual-addressing); the App ID needs both capabilities.

`tentaflow-core` features - default = `inference-whisper` + `camera` (GStreamer is mandatory
for the video pipeline). Key opt-ins:

| Flag | Purpose |
|------|---------|
| `docker` | Docker management (bollard) |
| `inference-llamacpp` / `inference-whisper` / `inference-sherpa` | llama.cpp / Whisper / sherpa-onnx backends |
| `inference-mlx*` | Apple MLX (macOS/iOS) |
| `gpu-cuda` | CUDA accel for llama.cpp + whisper |
| `gpu-vulkan` | Vulkan for llama.cpp + portable WGPU vision backend |
| `vision-cuda` | Burn vision CUDA backend + zero-copy CUDA preprocessing |
| `vision-ort` | ORT/TensorRT/CUDA for the main vision path; pulled in by `gpu-cuda` |
| `test-support` | exposes `flow_engine::node_adapter::test_support` (for benches) |

## Distribution editions (`tentaflow` crate)

`full` (default) is the historical set: cameras, vision, whisper, sherpa and
Supertonic. `slim` is `--no-default-features`: gateway, mesh, flow engine, dashboard,
addons and container management with NO local inference engine - for machines whose GPU
(a weak integrated one) makes local inference pointless, where every native library is
only install weight and another runtime dependency. `cargo tree` proves the split: slim
pulls zero whisper/llama/sherpa crates.

Two invariants make this work:

- **Whisper is target-gated, not just feature-gated.** `whisper-rs-sys` sits in a
  `cfg(not(macos/ios))` dependency block of `tentaflow-wrappers` and
  `tentaflow_wrappers::whisper` / `stt::whisper` carry the same `not(apple)` condition, so
  enabling `whisper` (via `full`) on Apple is a no-op instead of linking whisper.cpp next
  to MLX-whisper. Cargo cannot express "feature only on target X"; this is where that
  invariant is enforced.
- **The catalog is filtered where it is generated.** `build.rs::is_slim_edition()` (no
  local-engine feature set) makes the service-manifest generator keep utility infra
  (`resource_kind = "infra"`), every cloud provider (anything with `[deploy.external]`) and
  every agent CLI engine (`category = "agents"` with `[deploy.native] runtime = "managed-cli"`)
  - 26 entries instead of 97. A coding-agent CLI is not a model engine: it has no weights,
  needs no GPU and downloads only the vendor binary, so the one edition whose whole point is
  having no local inference engine still installs it - and the generator asserts those entries
  survive the filter, because a silently trimmed catalog leaves account management with nothing
  to show. An engine reachable both remotely and locally (ollama) keeps
  only its external section: the local deploy would pull a model, which is the one thing
  this edition does not do. It filters in the ONE generator because both
  the Rust registry (`services_generated.rs`) and the GUI catalog
  (`www/js/generated/services-manifest.js`) come out of it; filtering one path only would
  show tiles the backend then refuses to deploy.
- **The coding-agent bridge ships with the server, it is not built on the node.**
  `tentaflow/build.rs` compiles `tentaflow-coding-agent-bridge` beside the `tentaflow` binary
  and both release workflows stage the pair into the archive (Linux asserts it is executable,
  macOS also asserts arm64 and that it links no non-system dylib), so installing an engine needs
  neither a Rust toolchain nor a route to a crate registry. The runtime copies that executable
  to `<cache>/coding-agents/bridge/<engine>/<native_source_hash>/server` (mode 0555) - outside
  the version directory an update replaces - and the sandbox binds that copy.

Model runners (RF-DETR detector, vehicle detector, state classifier, plate OCR) live in
`vision/runners.rs`, NOT under `services::camera_ingest`: they are shared by the camera
analysis engine, the flow vision node, local CV and the inference batcher, and only the
first of those is camera-bound. Keeping them under the camera-gated module made every
non-camera build fail.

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

## Configuration

`--config <toml>`. Sections: `[server]`, `[server.mtls]`, `[server.tls]`, `[protocols.quic]`,
`[mesh]`, `[load_balancing]`, `[monitoring]`. Default HTTPS/QUIC port **8090**.

`[server.mtls]` (optional) - Service-to-Core mTLS pinning for `/core/frame/pickup`.
Production: `pickup_required = true` + at least one `client_cert_fingerprints` (SHA-256 hex).

`[server.tls]` (optional) - `extra_sans = [...]` added to the per-installation HTTPS
certificate (`api/tls_identity.rs`): generated with rcgen into `<data>/tls/{cert,key}.pem`
(EC P-256, CN = hostname, SANs = localhost + hostname + every local IP + extras), regenerated
when a desired SAN is missing from the stored cert; when `<data>/tls` is unusable the node
serves an in-memory certificate generated for that process only. `/v1/models` reports `supports_embeddings` and
`supports_structured_output` per entry (the latter is true only for a LOCAL HTTP-transport
chat service - embedded, QUIC, mesh-forwarded and flow paths drop `response_format`).
`ChatCompletionRequest.extra` / `ResponseFormat.{json_schema,extra}` pass unknown vendor
fields through to HTTP backends verbatim. `/v1/embeddings` accepts `input` as a string or array
of strings only (token-id arrays → 400 `invalid_request_error`, no backend is token-in),
forwards `dimensions`/`user`/`EmbeddingRequest.extra` to HTTP backends (via
`envelope.meta["embeddings_user"|"embeddings_extra"]` on the flow path), always talks base64
to the backend and re-encodes at the edge per the client's `encoding_format`
(`EmbeddingResponse::to_wire_json`); `response.model` echoes the requested id.

## Transport architecture (2-tier) - every change must respect this split

### Tier 1: Binary primary (default)
WebTransport `/wt/api` + WebSocket `/ws/api` fallback, binary `MessageBody` (CBOR) protocol.
- **Frontend ↔ Core**: ALL admin UI, data fetching, chat, audio. The dashboard NEVER uses REST.
- **Addons ↔ Core** (wasmtime): host-function ABI via addon-sdk wrappers.
- **Services in mesh ↔ Core**: QUIC tunnel (mesh control plane).

### Tier 2: HTTP REST secondary - external integrations ONLY
- `POST /v1/*` (OpenAI-compatible: chat/completions, audio, embeddings) - for EXTERNAL
  apps using TentaFlow models. Auth: API key (`Authorization: Bearer`). NOT for the dashboard.
- `POST /core/frame/pickup` - Service-to-Core (yolo/whisper inference). HMAC `X-Pickup-Token`
  (one-shot, 30 s TTL). Production REQUIRES mTLS client-cert pinning.
- `GET /recordings/<ref>` / `GET /frames/<ref>` - signed-URL downloads (HMAC, TTL-bounded).
- `GET /models/manifest/<bundle>` / `GET /models/file/<bundle>/<name>` - vision model-bundle
  sharing between instances. Auth: signed URL OR `Authorization: Bearer <api-key>` with an
  explicit `('model_bundle', <bundle_ref>)` allow scope (default-DENY, general keys only) -
  works between UNPAIRED instances.
- `GET /project-studio/exports/<ref>` - Project Studio archive, signed-URL scope
  `ProjectStudioExport`.

Security (both tiers): HMAC SHA-256 (constant-time via `subtle`), audit log per outcome,
per-IP + global rate limit (429 + `Retry-After`), path-traversal containment, security
headers (HSTS unconditional). Production TLS 1.3 only, AEAD ciphers only.

NEVER enable `RUST_LOG=hyper=debug` in production without a query-string scrubber - HMAC
tokens in `/recordings/<ref>?token=...` URLs would leak to logs via the request line.

## Browser protocol codec

`tentaflow-codec-core` (pure Rust, no `js_sys`) owns the wire rules; `tentaflow-protocol-wasm` is a thin
wasm-bindgen layer over it. The wasm links NO typed `Deserialize` of protocol types: `build.rs` of the
codec crate derives a wire schema with `syn` from `tentaflow-protocol/src`, and one generic decoder
(`decodeMessageBody`) and encoder (`encodeBody`, `encodeBodyWithBytes`) are driven by it. Requests are
assembled in JS (`www/js/protocol/requests.js`, one function per request, called by `codec.js`); binary
arguments travel as the `{"$bytes": n}` placeholder. Schema field flags: `REQUIRED`, `NULL_WHEN_ABSENT`,
`KEEP_NULL` (`Option<Option<T>>` and `deserialize_with` fields keep an explicit null on the wire).

Decoded body contract: `body._variant` is the wire tag path (`ServiceBody.ReqOauthStart`); struct fields
sit on the object as camelCase of the Rust name (no snake_case twin); keys of maps and of
`serde_json::Value` are never converted; non-struct content is under `body.value`; u64/i64 are Numbers up
to 2^53-1, BigInt beyond; byte strings are `Uint8Array`. A new protocol variant needs no wasm change,
only a `requests.js` entry. `codec-core` has a differential test (typed `from_value` == schema decode for
every `MessageBody` leaf); `scripts/check-wasm-size.sh` enforces the size budget in CI.

## Flow engine

`tentaflow-core/src/flow_engine/`. DAG of typed nodes; `FlowEnvelope` carries a `FlowValue`
payload (Text/Json/Audio/Image/Video/Embedding/Other) + named artifacts. Entry points:
`execute_blocking` (full DAG) and `execute_streaming` (LLM streaming). Node adapters under
`node_adapters/`: trigger, llm, stt, tts (blocking + streaming, one node), tts_clean,
sentence_buffer, combine, condition, pii_filter, memory, embeddings, conversation_history,
knowledge_search, vector, store, tentagraf_openie, tentagraf_build, output, plus dynamic
`addon.*` blocks. User-defined flows are validated
(R1–R8) on save in `dispatch/handlers.rs`. `FlowDispatcher` resolves a flow per
`{model}:{service_type}:{modality}` or falls back to a synthetic flow (`synthetic.rs`).

Embedded streaming + tools does not work - a streaming LLM node runs WITHOUT tools.

Conversation history belongs to (organization, person or service), never to a session id: a
client may choose that id, so it proves nothing. `ConversationOwner` comes only from
`ExecutionContext::conversation_owner()` (never from `envelope.meta`), and every read, append,
count and summary of `conversation_messages` filters by it; the same session id opened by another
account or organization is another conversation. Rows from before v247 have a NULL owner and are
never returned. `settle_known_owners` (startup, once) gives one an owner only when this node's
registers (agent runs, project chats, Code Studio sessions) agree on it; a disputed or unproven
row stays stored and unread, and a register that cannot be read leaves the step for the next start.

"Generate again" is another execution of the same question, never another question
(`flow_engine/chat_turn.rs`, `conversation_turns`). The browser mints a UUID for every execution
before it sends it (`ChatStreamRequest.turn_id`) and names the one it repeats (`repeat_of`); the run
gets an id of Core's own. `RunningTurn::claim` (synchronous, before any await) and `ask` decide: same
owner and session, still the last question, same text and file bytes, nothing else running. Never
infer a repeat from text or time. `ChatTurn` travels in `Lineage.turn` and counts only in the
conversation it was asked in. History reads pass it: a repeat reads neither the question it repeats
nor its old answer, and `insert_conversation_messages` marks the old rows `superseded_by` in the same
transaction that stores the new answer, so a failed repeat changes nothing. Events and `ml_jobs` keep
every execution under its question.

**A stop and a save never race.** A stop cancels the token of the execution, and every write that ends
one (`insert_conversation_messages`, `conclude_conversation_turn`) checks that token under the writer,
inside its IMMEDIATE transaction. Whoever reads after the stop through the same writer reads the final
state, so nobody waits for a stream and no lock is held across one. The browser never guesses: after a
stop, an error, a lost link or a reload it asks `ChatTurnsRequest` and `applyTurn`
(`www/js/lib/chat-history.js`) shows what it is told. A save committed before the stop stands and is
shown whole; a cut or failed answer stays outside the model's memory and says so. A stored answer whose
documents its reader may no longer read comes back as `Withheld`, without its text.

**A page read by a model is whole or an error** (`services/document/mod.rs::whole_page`). Only
`finish_reason == "stop"` with content present is a read page (an empty text is a blank page); a token
limit, a content filter, a missing answer or a missing reason is an error, which lets the alias try its
next model. The check sits in `protection/reply.rs::Access::chat`, BEFORE the C2 attempt is closed:
checked by a caller, a cut page is already recorded as completed. So every new page reader sets
`ctx.task_kind = READING` and goes through `execute_chat`, never checks on its own. A Flow target
always ends with "stop", so `send_chat` reads `meta["llm_truncated"]` for it. A page server we ship must
report the real `finish_reason`; a hard-coded "stop" defeats the rule. The last token is no proof either:
`nemotron-parse` runs with `forced_eos_token_id`, which transformers writes at the token limit, so its
server judges by the length of the answer. `/v1/infer` has no finish reason, so its OCR services stay
outside it. An ordinary chat answer cut by its limit is still completed.

**The in-process page reader** (`paddle-ocr-mlx`, macOS; `vision::DocumentParser`) advertises no `chat`
surface, so an ordinary chat that names it is refused (`/v1/models` lists it like any other service). The
resolver admits its service by the engine of the service row, never by a name in the request, only for
`task_kind == READING` and only on the node that was given the page. `executor.rs::read_page` hands it the
page after `protection::prepare`, and its answer closes through `Access::chat` like every other. Never call
the parser from anywhere else: that would be a way around the permissions, the evidence and the strict mode.
The bridge holds ONE model and reads one page at a time; a page waiting for a model that was stopped or
replaced fails, because its evidence already names the old version.

## Sync (decentralized data)

Design: `docs/SYNC_LEDGER_PLAN.md`. SQLite = current addon/platform state; embedded **Fjall**
= Sync Ledger (operation log, outbox/inbox, ACK, cursors, hash-chain, snapshots, compaction).
The only active sync path is `sync/ledger` + `sync/runtime`; wire is binary CBOR over UFP/2
`channel=0x06 SyncLedger`. Platform tables synced per `sync/core_registry.rs`; runtime tables
(`flow_executions`, `audit_log`) are not. External secrets sync only via the allowlist
(`hf_token`, `ngc_api_key`), re-encrypted per node. Permission Engine + Sync Policy gate which
nodes receive which resources. Startup runs `ensure_default_core_sync_policies` +
`ensure_trusted_nodes_in_sync_identity` so Flow Builder, shared settings, identity and RBAC
reach the outbox without hand-seeding policies.
Ledger pending work is indexed, not scanned: `FjallStore` keeps an in-memory index of unacknowledged outbox rows and unapplied inbox rows (per-author chains in `node_seq` order, merged by HLC, with the inbox writes of an addon store that does not answer held apart per (org, addon) and tried with one write per maintenance tick; rebuilt on open and after a partition reset), because applied/acked rows are never pruned and a scan would grow with every op ever written. Every write path updates it under the same lock as the read-modify-write. A core write, an ACK and a repair request wake the push scheduler (`wake_push_scheduler`, 150 ms debounce) instead of waiting for the 5 s tick; the permission backfill runs single-flight off the scheduler task. An addon instance replicated disabled still gets its aliases materialized (`materialize_installed_instance`), since an alias has one owner and the enable path runs on one node only.
Model aliases (`core.model_alias`) are keyed by NAME, never by the local `id`; every write goes through
`repository` capture helpers, and the receiver refreshes the router cache after apply. An addon-owned alias
(`model_alias_owners.owner_type = 'addon'`) is node-local: not captured, never overwritten or deleted by a
peer. A platform-seeded alias (`db::seed::is_platform_seeded_alias`) replicates its binding but never its
removal. `backfill_model_alias_captures` (startup, marker-guarded) seeds the ledger from pre-existing rows.
Addon SQL writes replay per author in `node_seq` order (authors interleaved by HLC), never by partition hash.
A write parked `schema_pending` (replica lacks the table/column) holds back that author's later writes; a
write deferred as an ordering gap (missing row) does not. Writes to `__tentaflow_*` are refused by the
SQLite authorizer, also from triggers.
Every write to identity or RBAC (IAM dispatch, sync materializer, baseline import, SSO) must refresh the
`PermissionChecker` AFTER the write lock is released (`refresh_all` reads on its own connection); refreshes
are serialized and sync refreshes once per drain. Without it a new admin is refused until the 5-minute reload.
A core, KV or file operation that fails on this node's own state (lock, disk, memory -
`SyncLedgerError::StoreBusy` / `StoreFailing`) is never a conflict: its `InboxStore` (one core
table, a file store, an addon database) is held out of the drain window and tried with one
operation per maintenance tick; keep the `rusqlite::Error` in the chain, or the failure cannot be
told from a refused row. Every replicated kind whose rows can be removed or revoked belongs in
`is_lww_tracked`, under the version id its local writes stamp (`version_resource_id`); a revocation
never waits for its row. Every local write is
stamped by `stamp_local_write`, above the stored version and under this node's own id. A reseed is no
write: it states a row at the version stored for it, and a baseline import takes the donor's versions over
with the donor's rows (`take_over_row_versions`), so neither undoes a change it has not seen. A field that
grants or withdraws access and that most writes of its row do not state has an order of its own
(`FIELD_VERSION_SLOTS`: a node's operator flag, a member's own compliance rights): an absent field says
nothing, an explicit null resets it, and a removed membership resets it too, so a late write of the row
never returns what was withdrawn. The permissions of a built-in role (`BUILT_IN_ROLE_IDS`) come only from
this node's migrations, never from a replicated operation or a baseline. An account gets
its first membership once, when it is created or first activated, through a captured write - never from
a seed that runs on every start. A change that is not scoped to an organization (account, node
assignment) bumps the sync epoch of every organization. An open connection reads its organization only
through `SessionOrgContext`, never from a copy of its own.

## Mesh

First-contact pairing over iroh `ALPN_PAIRING` (len-prefixed CBOR); the handler
verifies `sender_node_id == iroh remote_id` and the Ed25519 key. Trust state lives in
`peer_persisted` / `peer_hints`. HMAC issuer keys mirror to trust-paired peers
(`MESH_MSG_HMAC_KEYS_SYNC`), in-memory only (revoke leaves no stale verifier). Cross-node
frame pickup proxies frame bytes over the mesh stream.

## Meeting Bot

Core is the iroh CLIENT of the per-meeting `teams-bot` sidecar. `MeetingManager::start_session`
registers a `QuicServiceHandle` (`iroh://<bot_endpoint_id>` + direct addr `127.0.0.1:<quic_port>`)
under `meeting-bot-<session_id>` via `ServiceManager::register_meeting_bot`; the reconnect loop
(`handles_cache::spawn_quic_reconnect_loop`) attaches `services/runtime/reverse_listener.rs`
(`accept_bi` on the connection Core dialled) ONLY when the handle carries a `ReverseWiring` -
set only for engines whose manifest declares `reverse_requests = true` (teams-bot does). Any other
service's `open_bi` is never accepted; per-service concurrency is capped
(`DEFAULT_MAX_REVERSE_STREAMS`), frames by `tentaflow_transport::MAX_FRAME_SIZE`.

The bot never picks models or flows: every speech segment is one `ModelPayload::FlowInvoke`
(`stream=true`) served by `meeting/flow_turn.rs` - session looked up by `meeting_id`, the
`container_name` must equal the caller's service name (a bot cannot drive another meeting),
pipeline (`stt_alias`/`llm_alias`/`tts_alias`/`flow_id`, migration 131, default flow
`MEETING_BOT_FLOW_ID`) read from the session row. Raw PCM is wrapped into WAV for STT, the
meeting context (active speaker, roster, last transcripts) is the trigger's `input_0`, meta
follows the envelope contract (`output_audio`, `model`, `stt_model`, `tts_model`, `format=pcm`).
Chunk order: `Transcript` (recorded BEFORE the first token), `TextDelta`, `AudioChunk`,
`Done`. The first 32 bytes of text are held back for the `<NO_RESPONSE>` marker - on a hit the
execution is cancelled and nothing (no held audio) reaches the meeting. Only
`SUMMARIZATION_ALIAS` still travels to the bot as env; `RESPOND_ENABLED=false` makes the bot send
`respond=false` and Core returns the transcript only.

Nobody is recognized by voice. The bot names a speaker only from what Teams shows
(`teams-bot/src/speakers.rs`): a contributing source (CSRC) is exact in time and names the speech, a
lit tile only teaches whose that source is. The light comes on late and stays on over the next
speaker's words, so it never names speech by itself, and a call without sources has no names. A
speaker who is not proven is an empty name in Core and `meeting.unknown_speaker` in the UI, never an
id, a guess or the last known name.

A sidecar is NOT a trusted peer. Both reverse entry points take `caller: Option<&ReverseCaller>` -
`None` is mesh forwarding (trust-paired node, unchanged access), `Some` is a container. For a
container the streaming path accepts ONLY `FlowInvoke`, and the unary path accepts only `Audio`,
`Completion`, `PromptFetch`, `MeetingEvent` and `Hearing`, each bound to a meeting the caller owns through
the one gate `meeting/flow_turn.rs::lookup_owned_session` (`container_name == service_name`, not
ended/leaving). Everything else (`Embeddings`, `Vision`, `Rerank`, `CameraCv`, `Documents`, …) is
`Unauthorized` - Core is not an anonymous inference proxy. `Completion`/`PromptFetch` stay open
because the bot's summarizer uses them; that is why the bot puts `meeting_id` into
`ModelRequest.metadata` for both.

A broken reverse stream must stop the work: `run_flow_turn` arms a `DropGuard` on the request's
`CancellationToken` (disarmed only when the stream ended by itself), so aborting the producer task
cancels LLM + TTS instead of running to the 120 s turn deadline. Independently,
`finalize_streaming_flow` cancels when `outbound_tx.send` fails - a dropped consumer never leaves a
flow grinding. Transcripts and answers are personal data: logs on these paths carry lengths,
latencies and ids only, never the text.

## Node startup

`tentaflow-core/src/bootstrap.rs` is the ONE startup sequence, called by both
`tentaflow/src/main.rs` and `tentaflow-mobile/core/src/runtime.rs`, in phases:
`open_database` → `init_core_state` → `build_router` → `CoreNode::start_router_and_addons` →
`start_mesh` → `start_background_services` → `start_server`. A host puts only the steps its
platform cannot share between phases (desktop: storage path overrides, cluster health, Ollama
detection, Meeting Bot cleanup, deployment resume, vision workers, cameras; mobile: sandbox
data root, model residency, diagnostics heartbeat, Bonjour FFI). Never re-add a startup step
at one call site only: mobile was a hand copy that drifted until no addon or native app worked
on iOS/Android (no `AddonManager` reached the server). Shutdown is shared the same way:
`CoreNode::stop_process_runtime` then `CoreNode::shutdown` (desktop stops its vision workers in
between). Mobile keeps the started node in `runtime::RUNNING`; iOS runs the shutdown from
`tentaflow_on_terminate` (`willTerminate`, ~4 s budget), and every pause flushes the addons'
durable state, because a suspended app is killed without a callback. Android has no terminate
hook: an Activity's `onDestroy` does not end the process, and core state cannot start twice.

## Addons

`tentaflow-core/build.rs` embeds bundled addons from `tentaflow-core/addons/` (addon.wasm +
manifest.toml + `migrations/*.sql`). `bundle_hash` includes migrations, so a schema change
forces reconciliation (a rebuilt bundled addon stays down until the new hash is approved).

Host fn `http.request` is **fail-closed**: it needs an admin-approved `[[network_rule]]`
(addon Network tab) - manifest declarations are NOT auto-approved, even with `required=true`.
`[[network_rule]].host` supports exact hosts, `*.domain` wildcards and `*`. Wildcards keep the
declared port and stay behind the host SSRF guard (public destinations only); exact-host rules
may target ANY address including private/LAN/loopback - that is the intended way to reach a
LAN service. Exact beats wildcard. `http.request` never follows redirects (the addon receives
the raw 3xx).

Host fns `directory_users/groups/roles/org_v1` (scope `directory.read`) expose the org identity
catalog. Rust addons get typed UI catalog v1 bindings via `scripts/gen-rust.sh` →
`addon-sdk/sdk/src/ui_v1/` (same codegen pipeline as C#/Python).

On macOS (no NativeAOT-LLVM host package) `build.rs` publishes C# addons in the image of
`scripts/dotnet-addons/Dockerfile` (pins only from `versions.env`); no Docker daemon = warning + skip.

Tool/block registries live only in memory: at boot `register_installed_runtimes`
restores tools and custom flow blocks from every ENABLED row in `addons` (aliases
stay as the DB left them; instances start via auto-start) - a restart must not hide
addon tools from agents. `call_tool`/`invoke_block` honor guest return code 3
(`ABI_OUTPUT_BUFFER_TOO_SMALL`: required length on `out_len_ptr`) by reallocating the
`on_request` output buffer and retrying, up to 8 MB; code 2 and other errors still fail.

Native apps compiled into core are listed ONCE, in `addon/native_apps.rs::REGISTRY`: each
`NativeAppHooks` carries the package's compiled `manifest` and an optional `catalog_name`. The
catalog registers the entries that have a name (TentaVM ships hooks with `None` until its tile
has a route), and a node decides from its OWN compiled manifest's `platforms` whether it runs an
instance (`local_platform_refusal`), never from the replicated instance row, which says what
the installing build supported.

Addon file stores (`[[file_store]]`, `addon/files/`): bytes are never served by digest alone. A mesh
fetch (`AddonFileOpen` + `AddonFileRange`) needs an assertion with workspace `addon-file`, and the holder
re-checks the live row and digest, its sync policy for the asking node and the addon's `on_file_access`
for the user; every refusal is the same `NotFound`, and a session answers only the node that opened it.
Fetched bytes enter `blobs/` only after the whole file matched the row's SHA-256. Cache eviction drops
only `local_blobs.origin = 2`; committed (0) and replicated (1) bytes stay, and a blob recorded twice
keeps the lower origin. File chunk/manifest ledger operations are compacted (tombstone: at once; live:
settled + 24 h), so a late node reads the file by mesh fetch; `core.blob` chunks are never compacted.

Native packages may declare `[[install_step]]` (`addon/install_steps.rs`): the Addons install UI
(`www/js/modules/addons/install-steps.js`) renders each step's field schema (`select`,
`multiselect`, `checkbox`, `text`; static options) after the instance exists and runs it through
`AddonInstancePayload::ReqInstallStep` → `NativeAppHooks::install_step`. The instance stays
installed whatever a step reports; a failed step is shown as failed with a re-run, hooks must be
idempotent, and an `Err` from a hook reaches the wizard as `failed`. Step ids, field types and
key shapes are validated at manifest load; `bundled.rs` tests check the hook and that every key exists in all five locales.

Notable bundled addons: `eureka`, `company-lookup`, `contacts` (CRM source of truth), `memory`,
`embeddings-chunker`, `notes` (`workspace` layout on the `notes` collection: tabs, folders,
trash with 30-day retention and purge tombstones, `[[wiki-links]]` resolved per reader, FTS5
word search, collaborative documents and Markdown or ZIP import. The workspace in `client.wasm`
updates individual fragments through the SDK. The server checks direct, inherited and project
access. Core indexes authorized documents through the shared knowledge pipeline for search,
graphs and answers with citations), `deep-research` (thin facade over the web-research service).
Every host fn and export payload is CBOR with uint keys and `wire_enum!` numbers (types in
`tentaflow-sdk-spec/src/protocol/`, no JSON or TOML mode). `on_request` takes `ToolRequest
{0: tool, 1: params (CborMap), 2: user_id, 3?: idempotency_key}` and replies one CBOR `Value`;
`on_event` takes `EventDelivery`. Free-form content (tool/action params, event payloads, schemas,
flow input/result) is `Value`/`CborMap`; Core converts it to JSON only at its own boundary
(`protocol/value_json.rs`) and flow input/result to TOML in `host_functions/flow.rs`, refusing what
the target cannot hold instead of coercing. Captured SQL write params still reach the Sync Ledger in the `{"$bytes"}` JSON form, so a
non-finite REAL is refused on both the local and the storage-proxy path. `[[local_table]]` tables are
never captured; one statement writing local and replicated tables is refused (`mixed_local_replicated`).
Protocol `SCHEMA_VERSION` 36 (`tentaflow-protocol/src/envelope.rs`) - old/new binaries reject
each other on handshake; rebuild all mesh nodes together. Browsers are checked on the dashboard
WebSocket; nodes by ALPN, because every node-to-node ALPN name ends with the version
(`node_alpn!` in `net/iroh/mod.rs`). Never add a channel between nodes with a fixed ALPN name.

### Addon UI channel

Spec: `docs/ADDON_BINARY_PROTOCOL_v1.md` §4.3, §6.4, §6.5, §6.9, §8.2, §8.3, §10.3-§10.9, §20, §22. Code: `dispatch/ui_channel.rs`,
`dispatch/ui_lanes.rs`, `dispatch/addon_client.rs`, `addon/{ui_session,ui_stream,server_call}.rs`, `addon/host_functions/ui.rs`,
`addon/background/jobs.rs`, `www/js/sdk-runtime/{ui-freshness,client-host,client-imports}.js`.
- **Wire.** Structs and unions are uint-keyed maps; a union is `{0: discriminant, 1..n: variant fields}` (tuple
  payload at key 1, unit variant `{0: d}`, absent optional = no key, explicit null refused, key 0 first, keys
  strictly increasing, unknown keys refused) via `protocol/wire_union.rs` + `wire_union_meta!`. Unit enums are
  uints (`wire_enum!`); `PathSegment` is a bare tstr/uint; `HandlerMap` keys are `EventKind` numbers. Text stays
  only in free-form maps (`CborMap` params, i18n tables, form field id maps), state `Value`s and `BindRef`
  literals - no map mixes uint and tstr keys. Every number is pinned in `tentaflow-sdk-spec/wire-numbers.lock`:
  append-only, never renumbered or reused, a removed entry stays with ` reserved`. Golden vectors
  (`TentaFlow.Sdk.Tests/golden/vectors.txt`, shared by Rust, C# and `ui-golden-vectors.test.js`) are regenerated
  with `TENTAFLOW_PRINT_DOTNET_GOLDEN=1`, never edited by hand. The wasm codec (`tentaflow-protocol-wasm/src/ui_plan.rs`)
  projects numbers back to names (`kind`, enum names), so the JS runtime only ever sees names. ABI gate: every
  addon carries exactly one `tentaflow.wire_rev` custom section (u32 LE). Core reads it before
  instantiation. The build stamps the SDK revision (ADDON_WIRE_REV in tentaflow-sdk-spec/src/lib.rs,
  generated AddonWire.Rev for C#). Bump it for a changed encoding
  of an existing item in EITHER direction and for a new key, variant or discriminant in anything Core sends and an
  addon decodes (`ActionStatus`, `ResumeStatus`, host-function replies); only an addon-to-Core addition old addons
  never send, or a new host function, needs no bump. Core checks it on enable (before the flag is written; any other
  boot error refuses enable too), on EVERY instance start, and before boot / sync reconcile registers tools and
  blocks (refusal recorded as `__node_status/<node>` = `wire_rev_refused`). A missing, malformed, duplicate or
  different revision gives AddonWireRevRefused. Link and initialization failures also prevent enable.
  The bundler validates the stamped section before embedding the module.
- **Lanes.** Every browser call (`Action`, `ServerCall`, `PanelOpen`) runs on the lane of (addon, user, panel), one worker at a
  time, shared by all the user's tabs. `ActionLane` is `serial` (default), `latest` or `stream`, declared on the
  handler or on a component's `lane` field; the declaration read last wins. An admitted `latest`/`stream` call
  supersedes queued and running calls of the SAME action from the SAME connection: the running one gets
  `ABI_ERR_OPERATION` from `ui_render_cbor`, both get an ack with `ActionSuperseded` (0x1207). Caps: 16 queued per
  lane, 32 lanes and 16 open panels per connection. A full lane answers `rate_limited` at once and never blocks; a call
  that waited 10 s without starting is refused `QueueWaitExpired` (0x120A) and never runs.
- **Hard action deadline.** `serial`/`latest` 2 s (`UI_HANDLER_BUDGET`), `stream` 120 s (`STREAM_ACTION_DEADLINE`).
  Desktop cuts an overrunning action with an epoch trap: ack `Error` + `AddonTimeout` (0x1F03), the trapped
  instance is never pooled again. A blocking host call (HTTP, LLM, SQL, sleep) is NOT interrupted. `PanelOpen` has
  no hard limit; mobile (wasmi) only measures. Long work goes to a user-scoped job (`job_start_v1`: runs as the
  calling user off the panel lane, `JOB_DEADLINE` 10 min, 1 running per user / 2 per addon) or a Core-owned stream.
- **Host-only completions.** Stream and job `on_complete` actions run only from Core, with
  `__host_completion: true`; a handler trusting `text`/`citations`/`result` must check it. Core strips every `__`
  key from browser params except `__ui` / `__ui.<path>` (`is_host_reserved_param`), and a browser Action naming a
  live completion id (`HostCompletions`) is refused `UnknownAction`. A completion id must never be a declared action.
- **Ordered outbox.** Everything to the browser goes through the connection's `UiOutbox` (`UiChannelEnvelope`);
  `msg_id` is assigned on send, so it is continuous. The host sends `ActionAck` only after the call's messages,
  on the same queue. On overflow (1024 messages or 8 MiB, the last 1 MiB kept for host answers) the backlog is dropped and exactly one `PanelReset` per open panel is sent;
  queued acks and panel errors survive. The browser resyncs (PanelClose + PanelOpen) on a gap, PatchRejected or
  PanelReset. Actions are never replayed, except a debounced action that was never sent: it is held
  across a resync or disconnect (newest edit per handler, with the `include_state` values of its
  trigger) and sent once under the new epoch, and a toast (`addon.edit_held`, once per hold) tells
  the user. A panel being left (teardown, unloading page) holds nothing: an edit it cannot send,
  or one held before, is dropped with an `addon.edit_not_saved` toast.
- **Stamp and basis.** Only the host stamps a call (`UiCallStamp`); an addon can neither see nor forge it.
  `basis_seq` = the request's own intent for an action / PanelOpen; for background work it is the last intent
  the connection completed BEFORE the call started, never one that completed while it ran.
- **Routing.** Action and PanelOpen messages go only to the stamp's connection. Background messages go to the
  connections of the instance's fixed background user that have the panel open, or with `ui_render_cbor_to_v1`
  to addon-named users ∩ open panels ∩ visibility (`session_sees_addon`, as in `may_open_addon`). No user or no
  recipient means nothing is delivered; there is never a broadcast. Epochs are process-unique.
- **PanelOpen.** Only the 5-arg `on_panel_open(panel_ptr, panel_len, epoch, ctx_ptr, ctx_len)` is called; ctx =
  `PanelOpenContext` CBOR (locale, `collection_cursors`), Core overwrites `user_id` and the epoch.
- **Validation.** Every shell / fragment passes `validate_shell` / `validate_tree`. Reserved roots include `__ui`
  (written only by the browser, never by Core or an addon) and `__item` (read-only, templates only). Local
  capabilities: `[local_capabilities] declarations`; `confirm` is on by default, `copy` needs admin approval of
  `ui.local.copy`. Addon texts come from `i18n/<locale>.json`: all five locales mandatory for bundled addons,
  part of `bundle_hash`, validated at install, merged table capped.
- **Collections.** `CollectionDelta` lives outside the revision chain. Core never renumbers `seq`; it checks
  continuity per connection and a gap resets that tab's panel (`PanelReset` `collection_gap`). The browser keeps
  collections per (server, user, addon, panel) for the page lifetime and sends cursors on reopen/resync.
  The receiver state is `DeltaCursor {seq, resetting, reported}`: a delta applies when `base_seq <= seq < d.seq`
  (overlapping windows of several senders are fine), `d.seq <= seq` is AlreadyHeld, during a chunked reset
  only `base_seq == seq` continues, the first reset after PanelOpen always applies. The rule is mirrored in
  Core `ui_session.rs`, C# `Collections.cs` and browser `collection-store.js` - change all three together.
  Core holds another sender's window that arrives before or between a reset's chunks and sends it behind the last one;
  treated as a gap, it reopened the panel in a loop for as long as a fan-out worked through a backlog. Who sends is
  known only to Core (`ui_session.rs` `CallId`, no mirror): a reset belongs to the call that began it, so no other
  call's window continues it however well its base fits. A call that ends without the last chunk, or a held window
  dropped over the 4 MiB cap that the reset does not cover, reopens the panel once per collection until a reset
  completes.
- **Revisions are Core's.** The host assigns state revisions per recipient; addons send 0/0. State messages
  before the panel's shell and split (`truncated`) snapshots are refused. An addon must NEVER keep its own
  revision or generation counter (static, KV or blob): pooled instances and several tabs make it wrong.
- **Panel streams are Core's.** After `ui_stream_bind_llm_v1` Core owns the LLM stream: it coalesces,
  optionally filters citations, caps and writes the panel state, and ends it with the panel/connection/addon. The addon does not
  pull a bound stream. A stream an addon starts carries the same addon identity and flow scope as the blocking
  path (`routing::apply_caller_scope`); flow citations reach the completion; a finished flow step counts as
  liveness only before the first token; 180 s total. Rules: `tentaflow-core/docs/ADDON_HOST_FUNCTIONS.md`.
- **Browser.** A local action never consumes the backend intent counter, and a local touch gates only
  SlotShow/SlotHide (never SlotContent). `__ui` persists with a flush on `pagehide`. Editing chords and AltGr
  typing are never addon shortcuts. `[application] layout = "workspace"` hands the addon the main area.
  Two-way binds write the store only under `__ui` and `__draft`; a bind to addon state needs an Input/Change
  handler that carries the value. `flush_debounce` sends pending debounced actions inside its step. A debounced
  save is flushed on teardown, `pagehide` and `visibilitychange`, and PanelClose waits for its ack.
  `ShortcutDecl.in_editable` is allowed only for Mod chords, Escape and F1-F12.
- **Client code** (`[client]`, `client.wasm`, `#[client]` / `#[server]`). Core admits it only for a package compiled
  into the LOCAL binary whose approved bundle hash matches (K9, `bundled::client_code_admitted`); module bytes never
  come from the DB, sync or an upload. An instance belongs to one panel epoch, so nothing durable may live in its
  memory. A client writes state only under `__ui` / `__draft` / `__optimistic`, renders only slots declared
  `owner: client` and names only actions Core already knows (K11); those browser checks protect the panel, never Core:
  `ServerCall` arguments are as untrusted as action params. Every segment has 20 M fuel and a state read pays per
  byte, so an unbounded tree or list is read with `collection_query`, never `state_read`. A `#[server]` function
  that writes MUST be `mutates` with a `replay` check: the browser host issues the idempotency key, a retry after a
  lost reply returns the stored result instead of running twice, and `replay` (`tf_auth__*`) decides whether the
  caller may still see it.
- **Documents by `doc_id`.** With `RichEditor.doc_id` the browser opens a document of the panel's collection itself
  (`CollabFrame::Open`); only drafts and documents outside it go through the addon's `reissue_action_id`, matched by
  nonce. Handles close with the panel. A refused `Open` says `Unavailable` for missing and forbidden alike.
- **Persisted `__ui`.** `UiDecl.persist` needs one `persist_shapes` entry per path; an id that is not
  `prefix_<32 hex>` is dropped on reload without an error, so test ids must have the real shape too.
- **Fuel.** `DEFAULT_FUEL_LIMIT` = 1 G per call, one constant for wasmtime and wasmi. On mobile (no epoch
  trap) fuel is the only hard bound on a runaway call.

### Web research

`tentaflow-core/src/web_research/` is the central public-web service for addons (scope
`web.research`, SDK `web_*` wrappers): search providers (`searxng`, `duckduckgo`, `brave`,
`tavily`), public URL reading with DNS pinning / redirect revalidation / body limits, and batch
`read_search_results` (`search_limit` = candidates read, `read_limit` = pages returned). Every candidate is read in parallel, up to 20 at once within a 15 s deadline
(`web_research::read_ranked`); read one by one, every unreadable page (video, store, social shells)
cost a full render and a research call took 31-47 s. The addon path then ranks the pages it read
against the request's `question` (default: `query`) with the `rag-reranker` alias and returns the
best `read_limit`, best first (no score on the wire: a new reply key would need an
`ADDON_WIRE_REV` bump); without a reachable reranker they keep search rank order. Never pick by arrival order: that selects by server speed. The Browser Renderer renders up
to `BROWSER_RENDERER_PAGES_PER_CONTEXT` (20) pages per user context at once; a single lock per
context made the parallel reads queue again.

Provider resolution when the request omits `provider`: local running `searxng` service →
otherwise a visible remote `searxng` in the mesh registry via `MeshCommandType::WebResearch`
(so mobile nodes need no direct HTTP to another node's loopback) → otherwise public DuckDuckGo
HTML. Page URLs from search always go through the public-URL SSRF guard.

Reading is not a tag-stripper: `reader.rs` fetches only public readable content types, then
`extract.rs` runs `readability` (no independent HTTP client), falling back to local semantic
block scoring. Responses carry extraction method, char/word counts and `quality_score`.
`mode="auto"` uses Browser Renderer when one is reachable, `mode="browser"` requires it,
`mode="static"` forces the HTTP/readability path.

## Service Containers

`tentaflow-containers/tools/_services/*.toml` register infra services with a Docker and a
native (`python-bundle`) deployment.

- `searxng.toml` - public-web search; both variants enable JSON output for `web_research`.
  Not available natively on iOS (it is a Python web app, not an embedded Rust engine).
- `browser-renderer.toml` - Playwright Chromium for JS-heavy pages; exposes `/render`,
  `/contexts`, `/health`, one persistent context per `user_id` (isolated cookies/storage),
  idle eviction by `BROWSER_RENDERER_CONTEXT_TTL_SECONDS`, cap
  `BROWSER_RENDERER_MAX_CONTEXTS`. It validates public URLs before navigation and aborts
  private/local subresource requests inside Playwright routing.
- `test-runner` - see Project Studio below.

LLM engine versions live in the container manifests: vLLM 0.34.0 on PyTorch 2.14.0 +
torchvision 0.29.0 (cu130), SGLang 0.5.23 on PyTorch 2.14.1 + torchvision 0.29.1 (cu130 only -
no CUDA 12 wheels since 0.5.20; ROCm torch from `whl/rocm7.2`). ROCm vLLM variants install from
the official ROCm wheel index, whose vLLM wheel pins its own torch build - so the shared vLLM
`requirements.lock` pins no torch and only the cuda variant carries the torch triple. vLLM
0.34 has no `--task`: pooling engines (embeddings, rerankers) launch with `--runner pooling`.
DGX Spark builds vLLM 0.34.0 from source (`vllm-spark`). The DeepSeek DSpark variant
(`vllm-dspark-src`, and `scripts/build-vllm-spark-venv.sh` for the native cluster) stays on vLLM
0.28.0, because its local `nvfp4_ds_mla` patch targets that tree: from 0.34 upstream defines
`nvfp4_ds_mla` itself as a different, SM100-only NVFP4 format, while DeepSeek V4 still rejects it.
Profile `vllm-dspark` is legacy (external vLLM 0.24 image + old overlay). vllm-metal is pinned as
a PAIR in its bundle (`vllm_version` + `vllm_release_tag` + `vllm_metal_version`, never
`releases/latest`): a plugin release X.Y requires vLLM core X.Y, installed from vLLM's prebuilt
macOS arm64 wheel.

vLLM recipes (`tentaflow-core/src/deploy/vllm_recipes.rs`) resolve in a cascade: exact HF id →
normalized id (quantization/packaging suffixes stripped, same org then canonical orgs) →
architecture family from `config.json` (`Qwen3_5*`, `Glm4*`, `DeepseekV3/V4*`, `Llama*`, …).
`vllm-recipes/recipes.json.gz` is regenerated by `scripts/update-vllm-recipes.sh`; hand-curated
entries go in `vllm-recipes/supplement.json` (upstream wins on overlap). The VRAM calculator counts
KV only for `full_attention` layers (`layer_types` / `full_attention_interval`) and adds the GDN
recurrent state for `linear_attention` layers.

Multi-GPU NCCL engines (vLLM/SGLang, native + docker) get `NCCL_P2P_LEVEL=SYS` automatically
(`services/deploy/gpu_topology.rs`, `nvidia-smi topo` cached per process) ONLY when a selected pair
is NODE/SYS with P2P OK and no NVLink; any `engine_env.NCCL_P2P_LEVEL` (even empty) disables it.

## ML Studio training tracks

`tentaflow-core/src/ml_studio/` drives three vision tracks off ONE COCO dataset, each with its
own Python training service under `tentaflow-containers/training/`:

| Track | Core driver | Service | Artifact |
|-------|-------------|---------|----------|
| detection (17 ADR classes) | `train_recognition.rs` | `rfdetr-training` :8202 | RF-DETR checkpoint |
| attribute classifier (`stan`) | `train_classifier.rs` | `classifier-training` :8203 | ONNX timm |
| OCR reader (`kod`) | `train_ocr.rs` | `ocr-training` :8204 | `adr_ocr.onnx` + alphabet |

**The `approved` gate is mandatory for every track.** Only images with `approved: true` enter
training; unreviewed auto-label predictions (`predicted: true`) must never train the model on
its own output. Detection filters in `pool_splits` (Core), the other tracks in `_collect_*` of
the service. A dataset where NO image has an `approved` field never passed our editor (external
COCO) and is used whole.

OCR trains on plate ROWS: an `ocr` attribute value `<kemler>/<UN>` (e.g. `99/3257`) labels the
top and bottom row, cut with the same 6% gap as runtime (`SPLIT_MARGIN` in `vision/adr_ocr.rs`).
Real rows are mixed with synthetics generated from the deployment's `adr-list.json`
(`synthetic_per_epoch`, `real_repeat`). On success Core immediately calls `/export` - the
artifact is ONNX + alphabet, not a torch checkpoint, and the service rejects an export that
diverges numerically from the model. `scripts/train-adr-ocr/` is only an eval harness.

Cancellation: `MlStudioTrainCancelRequest` (one variant for all tracks) → flag in `live_view`
+ service `POST /cancel/{job_id}`, and mesh command `MlTrainCancel` for remote training.
RF-DETR and LLM cancel by killing the child process (`RFDETR.train()` is one blocking call);
classifier and OCR cancel cooperatively per batch. A run orphaned by a Core restart is closed
by `reconcile_orphan_local_run` - the `register_local_run` marker distinguishes "we supervise
this" from "nobody watches this", with no time heuristics.

## TentaNas - nawigacja targetów i aktualność operacji

- `tentaflow-core/www/js/modules/tentanas.js` używa jednej instancji ekranu:
  `drawNode()` tworzy nagłówek i zakładki, a `drawTab()` wybiera listę N12 albo
  detal N19 w zakładce `shares`. Detal jest stroną, nie oknem; kreator i potwierdzenie
  usunięcia pozostają dialogami. Nie tworzyć fasady ekranu przez `Proxy` ani kopii
  jego prototypu w celu podmienienia autoryzacji lub nawigacji.
- `targetId` jest trwałym identyfikatorem zasobu, zapisywanym przez `setLocation()`
  jako `target` w hash, np. `#/tentanas?node=helios&tab=shares&target=scratch`.
  `mount(params)` odtwarza wybór po reload. To istniejący mechanizm ekranu,
  bez nowego globalnego routera. `replaceState` nie dodaje wpisów historii:
  przycisk „Powrót do udostępniania” nie jest odpowiednikiem Wstecz przeglądarki.
- `openTarget(id)` ustawia zakładkę `shares`, jej aktywny element i adres;
  `openTarget(null)` wraca do N12. `sharesFilter`/`sharesQuery` zachowują filtr
  i wyszukiwanie przy tym powrocie w ramach tego samego ekranu. Zmiana węzła
  i ponowne `mount` resetują je; nie są utrwalane w URL.
- Alert podaje nazwę targetu przez `switchTab('shares', { target: name })`.
  Lista w `tentanas/targets.js` rozwiązuje ją do `targetId`, czyści oczekującą nazwę
  i wywołuje to samo `openTarget`. Nie używać nazwy jako identyfikatora żądania Get.
- `openTargetDetail` wiąże aktualność z podłączonym elementem detalu, nieusuniętym
  ekranem i pierwotnym węzłem. Po zmianie kontekstu spóźnione Get/List nie rysują
  starego detalu. Odczyt nie zastępuje niezapisanego draftu allowlisty, także gdy
  użytkownik zaczął pisać podczas oczekiwania na odpowiedź.
- Wspólne `withSudo(fn, title, isCurrent = () => true)` zawsze sprawdza pierwotny
  `nodeId` i `disposed`, a opcjonalny predykat zawęża wywołanie do aktywnej powierzchni.
  Kontrole następują przed/po odczycie środowiska, po dialogu hasła i po uzbrojeniu
  kanału. Detal przekazuje predykat jawnie przez kreator, zapis allowlisty,
  zmianę enabled i usunięcie. `mountTargetsSection` na N12 również wiąże predykat
  z pierwotnym węzłem i `host.isConnected`, przekazując go do wszystkich czterech
  wejść: tworzenia, edycji, zmiany enabled oraz usunięcia. Utrata kontekstu przed potwierdzeniem hasła nie może
  wysłać ani `ElevationArmRequest`, ani mutacji. To nie jest anulowanie żądania,
  które już wysłano; nie obiecywać cofnięcia wykonanej operacji po zmianie widoku.
- Testy przeglądarkowe `tests/e2e/tentanas-targets.spec.js` mają sprawdzać ten
  przepływ przez rzeczywiste `mount`/`drawNode`/zakładki/`drawTab`, nie pustą atrapę
  powłoki. Oddzielnie sprawdzać powrót N12 z filtrem, reload/deep link, alert→id,
  zmianę węzła i odłączenie detalu podczas Get/List oraz dialogu sudo, a także
  poprawną ścieżkę „zapamiętaj” (uzbrojenie i jedna mutacja). Podstawiony transport
  i adapter hash testu nie dowodzą działania globalnego routera, Rust dispatch,
  configfs ani prawdziwego NAS. Wyniki i bieżący odbiór opisują raporty, nie ten plik.
- Testowa zależność happy-dom ma dokładny pin `20.11.2`: naprawia utratę callbacku
  MutationObserver po GC, która zostawiała nierozwiązane potwierdzenia `tf-window`.
  `www/js/sdk-runtime/dom-observer.test.js` uruchamia osobne procesy Node z `--expose-gc`
  dla rzeczywistych przepływów create/delete chronionego snapshotu; transport i sudo
  są fixture. Nie zastępować tej regresji wydłużaniem timeoutów ani retry.

## TentaNas - kontrakt wykonania Elastic

- A2.2: trwały service-mode zapisuje Hold przed globalnym RO i jawny Resume przed RW; zwykły Restore/startup nie konsumuje Hold, a Inspect rozdziela intent od niezależnego pomiaru RO/RW.
- C1: helper 0.11 przechowuje pojedynczy opcjonalny `cache` (`ElasticDiskSpec`) i rolę Cache; migracja DB 11 rezerwuje data/parity/cache atomowo, zachowując aliasy i klucze obce. Create przyjmuje najwyżej jeden cache, a N08B/N11 pokazują cache osobno: jego pojemność nie wchodzi do sumy danych ani ochrony parity, zaś brak pomiaru pozostaje nieznany.
- Rezerwacje cache są objęte globalnymi claims i świeżą walidacją tożsamości nośnika. C1 nie dodaje nowych wariantów routera; dalsze typed operacje wymagają właściciela `dispatch/mod.rs`.
- Schema 9 zapisuje job, macierz, dyski, aliasy i operację atomowo w IMMEDIATE; synchronous=FULL dotyczy wyłącznie writera NAS.
- E2-08 rozszerza schema 10 o sync/scrub. Przyjęcie zapisuje job i nową intencję w jednej transakcji; końcowy job, wynik operacji i stan macierzy są finalizowane razem po ponownej walidacji właściciela/ID/rodzaju. Kandydat odpowiedzi i log joba nie są terminalną historią. Przyjęte operacje nie podlegają anulowaniu ani automatycznemu retry.
- Kontrakt helpera 0.8 rozdziela rc transportu od wyniku narzędzia. Odmowa przed rozpoczęciem nie degraduje zdrowej macierzy; utrata odpowiedzi lub rozpoczęta awaria zachowuje needs_attention. Get/List pokazują ostatnie próby, ostatni udany Sync i rzeczywiście zakończony Scrub; nieznana próba nie zastępuje potwierdzonego wyniku, a `None` liczników nie oznacza zera ani bieżącej ochrony danych.
- Helper 0.7 utrwala root journal przed mutacją; globalne rezerwacje i wspólny lock chronią dyski oraz przestrzeń mountów także przed objętymi guardem operacjami ZFS w obu kanałach brokera.
- Create/restore po przyjęciu nie podlegają cancel ani cancel_all; utrata nadzoru core oznacza needs_attention, nie zakończenie I/O ani zwolnienie rezerwacji.
- Przywracanie przy starcie szereguje macierze oraz właścicieli globalnym mutexem asynchronicznym procesu. Następne zadanie rusza po zakończeniu body, utrwaleniu wyniku i usunięciu poprzedniego z rejestru; błąd lub brak sygnału zatrzymuje kolejkę bez retry. Ręczne operacje nadal podlegają niezależnej, nieblokującej blokadzie roota.
- Odczyt helpera waliduje właściciela, intencję, role i tożsamość filesystemów niezależnie od historycznego etapu journala. Potwierdzony brak montowań może dać pending zamiast odrzucenia historycznego Ready; brak pomiaru pozostaje unknown. Wynik mutacji Ready nadal wymaga wszystkich obecnych i zamontowanych filesystemów, unii oraz checkpointu sync przy parity.
- Dowolna zachowana macierz blokuje uninstall. Trwały marker teardown i kontrola intentu w tej samej granicy transakcyjnej odmawiają spóźnionego create bez uruchomienia body.
- Claims nie ujawniają cudzych właścicieli/speców; namespace_clear musi być potwierdzone. Nazwy tentanas i tentanas-branches są zastrzeżone.
- Sześć adapterów WASM/codec obejmuje Plan, Capabilities, Create, List, Get i Restore; testy roundtrip wymagają aktualnego artefaktu, nie atrapy eksportów.
- UI listuje ZFS i Elastic niezależnie; `elastic-detail.js` odczytuje Get i oferuje jawne odtworzenie montowań. Istniejący hash używa `array=<name>` wyłącznie zamiast `pool`/`dataset`; powrót, reload i odnośnik dysku przechodzą przez rzeczywistą powłokę, bez nowego routera. Nieznane bajty/ochrona pozostają nieznane, a `creating` nie oferuje Restore.
- Jeden kreator obsługuje ZFS oraz Elastic bez cache: aktualne Capabilities, snapshot podglądu po wyborze danych/FS/parity i oddzielne przepisanie nazwy przed Create. Zmiana draftu unieważnia plan; busy działa przed sudo, a wynik job/approval/unknown nigdy nie uruchamia automatycznego retry. Callback po opuszczeniu wyniku prowadzi do detalu, Zadań albo świeżej listy.
- UI nie oferuje Anuluj dla jobów elastic_create/elastic_restore. Zatwierdzenie przechwytuje węzeł i konkretną tabelę przed dialogiem; sprawdza aktualność także po dialogu, w withSudo/remember i przed wysyłką. Detal i kreator odrzucają spóźnione callbacki obcego węzła/powierzchni.
- Zakres: powyższe dotyczy pustych macierzy i odtwarzania montowań, nie ochrony danych użytkownika przez sync/scrub/fix, korupcji/utraty dysku, cache/mover ani ENOSPC na tych macierzach. Cache, mover, foldery/share'y, rozbudowa, sync/scrub/fix i usuwanie macierzy nie mają w tym przyroście przycisków. Dowody odbioru poszczególnych przebiegów (VM, joby, identyfikatory) żyją w `tests/infra/tentanas-vm/README.md` i raportach, nie w tym pliku.

## TentaNas - prywatna VM do testów operacyjnych

- A2.1: helper 0.9 i `elastic_namespace.rs` tworzą prywatne schema 2, zachowując publiczne schema 1 bez migracji/adopcji. Kotwica boot/PID/start/ns/binarka/SHA/FUSE; child zapisuje zamiar przed publikacją i kończy po ACK, parent tylko odczytuje journal. Wszystkie prywatne operacje sprawdzają namespace i hostową publikację, bez fallbacku; Restore bez mkfs, żywa kotwica może ponownie eksportować ten sam FUSE na pusty cel. Nie zamyka to A2/E2-09/movera, service-inhibit, crash, mmap ani restartu core/cgroup; szczegóły w README infrastruktury A2.1.
- `guest_writer_gate_probe.py` mierzy A0 dla service-mode movera na małych plikach OS, bez formatowania dodatkowych dysków, transferu i unlink. Local: bypass potwierdzony, umount busy 16 jest odmową, nie sukcesem odmontowania. Global: held FD daje remount EBUSY; po close/unmap remount 0, wszystkie cztery tryby otwarcia trzech aliasów EROFS 30 przy superblock/statvfs RO. Direct backing write pozostaje możliwy, mmap ENODEV oznacza nieprzetestowany wariant. Pełne A0/E2-09 otwarte: następnie izolacja direct branch przed copy/unlink. Raw mountinfo rodzica/aktorów i tożsamości są utrwalane przed syscall; brak dowodu blokuje komendę. Python 3.13+ / `trackfd=False`, prywatny journal/lock. Szczegóły: `tests/infra/tentanas-vm/README.md`, sekcja sondy A0.
- A1 `guest_branch_isolation_probe.py` / `test_guest_branch_isolation_probe.py`: prywatne branche na tmpfs ≤8 MiB i publikacja tylko FUSE. 14/14 tras direct/proc UID 1000 i userns odmówiło (open→setns, nie dowód samego syscalła setns); po held EBUSY global RO wszystkie otwarcia dają EROFS, root worker nadal zapisuje. Przyjęty zakres dotyczy tylko private-tmpfs/FUSE. Przypięty mergerfs celowo zachowany utrzymuje prywatny tmpfs, raw/pending trwałe. Mmap ENODEV nieprzetestowane; tmpfs volatile, bez crash/recovery, mkfs, copy/unlink i zmian produktu. Nie jest to odbiór całego E2-09 ani produkcyjnej architektury; brak retry/unmount/cleanup. Szczegóły w README infrastruktury.
- `guest_cache_probe.py` to zamknięta sonda E2-03: preflight → nc → race → enospc, logiczny cache=data1 32 GiB/data=parity 40 GiB. Piny binarek i root-owned fixture, dokładne seriale/FS/mounty/opcje, trwały pending, ten sam boot oraz inode locka EX/NB odmawiają podmian i ponowień. Operator zapewnia 64 GiB wolnego hosta; sonda pilnuje 2 GiB OS i limitu fillera 32 GiB/20 minut. Zmierzona policy: poniżej 20 GiB wolnego bez obiektów odmowa EROFS zanim dojdzie do fizycznego zapisu; fizyczny filler/held write kończy się tylko ENOSPC/28; NC wyklucza automatyczny spill, a nierozstrzygnięty append bez errno nie staje się sukcesem relokacji. Ścieżkowy getattr/newest sprawia, że rozmiar/inode fstat unii są obserwacją; dowód zapisu opiera się na backing device/inode, rozmiarze, SHA i markerze - direct FD pozostaje ścisły. To trzy bazowe pomiary E2-03, nie produkcyjny cache/mover, inne warianty polityk ani przyjęta architektura E2-09; testy lokalne nie dowodzą FUSE ani produkcyjnego movera. Brak retry/reset/cleanup; podstawa źródłowa w README stanowiska.
- Sonda E2-03 traktuje XFS `allocated` jako obserwację: odzyskanie spekulacyjnej prealokacji EOF nie zmienia dowodu treści.
- Wersjonowany `readonly-elastic-audit.py` wymaga prywatnego kontraktu stanowiska i SHA bajtów: seed/create/postcreate rozdzielają bootstrap, tworzenie i zatwierdzoną specyfikację. Odczyt candidate wskazuje dokładnie jeden journal po osobnym powiązaniu job/array/operation; nie oznacza Ready ani nie aktualizuje zaufanego kontraktu. Pełny audyt porównuje spec/owner, rzeczywiste UUID/FS, mounty, config i opcje mergerfs.
- `tests/infra/tentanas-vm/guest_e2_snapraid.py` zachowuje zamknięte fazy preflight/corpus/protect/verify bez Create/mkfs. Bieżący odbiór UI wybiera wyłącznie preflight/corpus/verify, nie CLI protect. Korpus wymaga osobnego przypiętego checkpointu pustej macierzy i tworzy trwały manifest losowych danych SHA/bytes/inode/device/mtime_ns; pending blokuje retry. Verify jest odczytem corpus_only również po legalnym restarcie, nie dowodem Sync/Scrub ani niezmienności content. Receipt/logi i baseline po ostatniej operacji trzeba odebrać osobno.
- `tests/infra/tentanas-vm/vm.py` jest jednym kontrolerem Python3 bez shell=True:
  create/start/status/ssh/inventory/stop oraz bootstrap-packages/install-packages.
  Nie jest częścią core ani produkcyjnym hypervisorem. Szczegóły i komendy opisuje lokalny README.
- `create --profile e2` wybiera OS12/data32/data32/parity40/cache1/spare40 GiB;
  domyślny `storage` zachowuje małe dyski, a manifest musi odpowiadać dokładnej mapie.
  Tylko E2 zapisuje losowy port API: loopback → guest8090, bez SSH forwarding.
  Pythonowe `storage` i `detach-data2` odmawiają E2 przed SSH i zapisem intentu.
- `create --profile block` ma wyłącznie dysk OS12 (bez ról danych i portu API) i służy
  pomiarom jądra w gościu: LIO + open-iscsi oraz nvmet + nvme-cli na 127.0.0.1, LUN-y
  z plików loop w `/var/tmp`, nigdy z dysków VM. Pakiety to dokładnie `open-iscsi nvme-cli`
  (nigdy `targetcli`); `iscsid.socket`/`iscsid.service`/`open-iscsi.service` i reguły udev
  open-iscsi są maskowane przed instalacją, alias `iscsi.service` musi być masked/not-found,
  a sonda wymaga braku iscsid, sesji, kontrolerów NVMe i modułów `target_core_mod`/`nvmet`.
  `storage`/`detach-data2` odmawiają block. Pozostawione urządzenia loop/iSCSI/NVMe łamią
  następne inventory - skrypt pomiarowy sprząta po sobie.
- Każde create zakłada nowy runtime mode 700 przez mktemp w `/mnt/d/repos`, poza Git.
  Wszystkie obrazy QCOW2, klucze, seed, QMP i stan procesu pozostają w nim.
  Nie dodawać hostowych dysków, backing/external data file, hostfs/passthrough,
  host sudo ani automatycznego kasowania runtime. Nowe role identyfikuje się
  serialem i UUID VM, nie przypuszczeniem, że `/dev/vdb` zawsze jest danymi.
- Obraz Debian 13 generic ma datowany URL i pin SHA512 w kontrolerze: oficjalny
  HTTPS również po przekierowaniu, bez deklaracji nieistniejącego podpisu PGP.
  Suma musi być sprawdzona przed qemu-img i bootem. Profil jest jawny:
  `q35,accel=kvm,smm=off`, bez automatycznego fallbacku. Nie służy testom SMM
  ani pomiarom wydajności sprzętowego NAS.
- SSH od pierwszego kontaktu sprawdza wygenerowany przed bootem klucz hosta
  z prywatnego seed/known_hosts. Hasła i root SSH są wyłączone; NOPASSWD
  dotyczy tylko konta gościa. Domyślna sieć ma `restrict=on,ipv6=off` oraz
  forwarding `127.0.0.1:port → guest:22` (E2 również API); nie ma dostępu guest do hosta/LAN.
- Sterowanie procesem sprawdza PID/starttime/argv/właściciela i UUID QMP.
  Stop używa powerdown, nie kill/pkill; timeout pozostawia stan do diagnostyki.
  `reset` jest twardym resetem gościa przez QMP `system_reset`, nie czystym wyłączeniem: gość traci
  RAM i zapisy, których nie zrzucił, a te, które dotarły do dysku wirtualnego, przeżywają, bo proces
  QEMU żyje dalej. `blockstats` czyta liczniki flush, `fault` uzbraja błędy odczytu dysku cache przez
  blkdebug (tylko profil e2-cache, VM zatrzymana, sektor w zapisanych danych, konfiguracja przypięta
  SHA wewnątrz sprawdzanego argv, historia usterek nieusuwalna). Blokada runtime jest dzielona:
  `ssh`, `status`, `blockstats` i `reset` biorą współdzieloną, pozostałe wyłączną; monitor QMP ma
  własną blokadę na `qemu.pid`, więc dwa polecenia QMP nigdy nie idą równolegle.
- `powercut` uzbraja filtr `blklogwrites` nad dyskiem cache, żeby dowód mógł zgubić dokładnie te
  zapisy, których gość nie zrzucił (`reset` zachowuje wszystko, co dotarło do dysku wirtualnego, bo
  proces QEMU żyje). Granicą cięcia jest **zapisany znacznik**, nie pomiar: `blockstats
  --record-cut-mark` to jedyny wyjątek od zasady „polecenia współdzielone nic nie zapisują" i
  dopisuje go do `powercut-marks.jsonl` pod własną blokadą; pierwszy wiersz dla danego cięcia jest
  rozstrzygający. Odtworzenie obrazu robi wyłącznie `c2_replay.py --apply`, które najpierw dopisuje
  wpis do `powercut-replays.jsonl`, i to **ten dziennik**, a nie suma obrazu, decyduje, czy
  porzucenie cięcia unieważnia przypadek. Sumy obrazu zostają jako dowód do porównania ręcznego,
  bo po prawdziwym cięciu obraz nigdy nie zgadza się z przypiętym przy uzbrojeniu.
  Start potwierdza QEMU, nie zakończenie cloud-init. Osobno sprawdzać SSH,
  cloud-init i inwentarz; dopiero stop/start z niezmienionym znacznikiem OS
  i innym boot_id dowodzi trwałości systemowego obrazu.
- Inventory V01 jest sondą pustego stanowiska: dokładne seriale/rozmiary profilu
  (sześć dla storage/E2, sam OS dla block),
  root tylko na OS, cache jako NVMe, pozostałe role jako virtio oraz brak
  partycji/FS/mountów na pięciu nośnikach testowych. Nie zastępuje przyszłego
  preflight sformatowanej macierzy.
- `guest_packages.py` rozdziela pobranie od instalacji zestawu pakietów profilu (pięć
  narzędzi storage; dla block `open-iscsi nvme-cli`)
  z zależnościami. Bootstrap zachowuje oryginalne źródła i stan apt, używa tylko
  oficjalnych HTTPS Debian trixie/updates/security main i weryfikacji podpisów.
  Jawny tymczasowy profil `bootstrap` otwiera ogólny egress, nie tylko apt;
  finally zamyka go po sukcesie, błędzie i obsłużonym SIGINT/SIGTERM.
  SIGKILL/awaria hosta pozostają granicą wymagającą diagnostyki. Nie dodawać
  hostowego proxy ani dodatkowych forwardingów.
- Pobrane archiwa, maintainer scripts i automatyka wymagają osobnego przeglądu.
  Instalacja pozostaje restricted, porównuje SHA256 całego cache i używa
  `--no-download`. Maski timerów/usług, brak aktywnego cron i blokady NVMe udev
  są sprawdzane ponownie przed instalacją oraz gotowością; szablonów systemd
  nie sprawdza się przez niepoprawne `is-active foo@.service`, tylko instancje.
  Zastane maski apt są zachowywane. Odmowa przygotowania przy już izolowanej VM
  nie restartuje gościa ani nie przerywa legalnej pracy apt.
- Awaryjne QMP quit istnieje wyłącznie w cleanup bootstrapu po nieudanym
  powerdown: pełna ponowna tożsamość i potwierdzenie zakończenia procesu.
  Nawet po odzyskaniu izolacji taki przebieg pozostaje błędem, bez gotowości.
  Zwykły stop nadal nie stosuje quit. Receipt downloaded/installed/ready to
  odrębne stany; nie ponawiać przygotowania przez kasowanie journala.
- Root gościa sprawdza DMI, ale sonda SnapRAID status zrzuca grupy/GID/UID
  do konta tentanas i używa nowego prywatnego katalogu na OS, nie macierzy.
  Dopiero poprawna sonda, guardy automatyki i blokada TCP443 tego samego
  publicznego IP osiągalnego podczas download pozwalają zapisać root-owned
  mode600 `/var/lib/tentanas-vm-packages/<uuid>/ready.json` z network=restricted.
- `storage RUNTIME {preflight,prepare,exercise,verify,corruption}` przekazuje wyłącznie UUID,
  sześć ról z manifestu i zamkniętą fazę do `guest_storage.py` na stdin,
  z jednym cytowanym JSON argv przez istniejący ścisły SSH. Wymaga restricted
  oraz pełnej tożsamości procesu; lokalne oczekiwanie SSH ma limit 900 s,
  nie gwarancję zatrzymania zdalnej operacji/rollbacku. Po timeout rozpoznać
  stan gościa i journal, bez zakładania zakończenia czy kasowania journala.
  Nie wywołuje pustego inventory V01 po formatowaniu: guardy pakietów/automatyki/dysków/FS
  należą do gościa. Przygotowanie jest jednorazowe; verify nigdy nie jest fallbackiem do mkfs.
- Faza corruption ma jednorazowy journal: corruption.before zachowuje poprzedni
  baseline/boot_id, stage=corrupting blokuje verify, a pełny sukces aktualizuje
  istniejące baseline/boot_id i przywraca exercised. Verify zachowuje znaczenie
  kontroli ostatniego ukończonego checkpointu po jego restarcie, bez aliasu.
  Original.json pozostaje niezmienny, obecność corruption blokuje ponowienie;
  powtórzenie fazy i verify w tym samym boot odmawiają bez zmiany journala.
- `detach-data2` utrwala intent i hostowy operation_id przed wewnętrznym
  replacement-arm. Po zwykłym stop mierzy SHA starego QCOW2 i zapisuje zgodne
  intent/state.retirement/retired-data2.json; kończy stopped. Kolejny start
  i restart pomijają cały drive/device data2, zachowując manifest sześciu ról
  oraz wycofany obraz jako dowód poza gościem. Retirement jest zachowane także
  w lokalnych stanach start/recover_start przed kontrolą tożsamości procesu.
  Pending intent blokuje nowy start, pakiety, storage i SSH; tylko ważny, zgodny
  intent wraz ze stanem pozwala status i normalny stop pierwotnego procesu.
  Osierocony intent przed zapisem stanu oznacza pełną odmowę wymagającą diagnostyki.
  Nie ma resume ani automatycznego reattach.
  Publiczne replacement-preflight/prepare/recover oraz verify po odłączeniu
  otrzymują replacement_id tylko z pełnego rekordu hosta; gość wiąże je z journalem
  i fizycznym spare, nie zmieniając pierwotnego manifestu/configu logicznego d2.
  Inventory V01 i pakiety po odłączeniu odmawiają. To utrata dostępu gościa do
  nośnika, nie test elektroniki.
- V04a dodaje zamknięte enospc-preflight/enospc tylko dla detached/restricted,
  z replacement_id z rekordu hosta i guardem completed replacement po stronie
  gościa. Przed mutującym SSH host wymaga statvfs(runtime).f_bavail * f_frsize
  co najmniej 3 GiB; brak pomiaru odmawia. Zakres to istniejący nowy plik przypięty
  do data2/spare, zapis przez unię przy wolnym data1 i moveonenospc=false, nie
  create-policy, pełna unia, cache/mover ani parity ENOSPC. Przyjęty FUSE cache
  config to cache.files=libfuse (nie off), z wyłączonymi writeback, direct_io,
  kernel_cache i auto_cache oraz cache.statfs=0. Wczesna wersja guarda (`free<=2 MiB`)
  błędnie odrzucała przy `available=0` z powodu 16 MiB wewnętrznej rezerwy ext4;
  poprawiony guard wymaga `available==0` oraz bilansu
  `abs(before.free-after.free-allocated_bytes)<=2*chunk`, przy zachowaniu wszystkich
  guardów errno/inode/payload - bez parsera sysfs i bez stałej rezerwy 16 MiB.
  Cleanup usuwa tylko własny plik; journal pozostaje pending z cleaned=true, bez
  completed/retry aż do potwierdzonego przebiegu.
- Tożsamość FS/UUID całych dysków jest sondowana bez cache przez `blkid -p`,
  oddzielnie od seriali/topologii lsblk i podpisów wipefs. Opóźnione dane udev
  po mkfs nie mogą zastępować rzeczywistego pomiaru. Journal format_pending
  może oznaczać wykonany mkfs przy zerowym liczniku potwierdzonych formatów;
  nie usuwać go ani nie ponawiać prepare po częściowej fazie. Stanowisko i jego
  journal zachowuje się jako dowód, a nowy przebieg wymaga nowego pustego runtime.
- Pomiar statvfs unii dwóch niezależnych FS sumuje ich pojemności - nie przenosić
  wniosków z testu jednej gałęzi/katalogów na wspólnym FS na ten przypadek.
  Identyfikacja wersji SnapRAID/mergerfs musi iść przez zainstalowany dpkg + SHA
  binarki, nie przez własne `--version` narzędzia (w tym środowisku zwraca
  `vnone`/`vunknown`, nie wersję hosta).
- Zakres stanowiska ogółem: pomiary pustego bootstrapu, izolacji, cichej korupcji
  (wykryj → scrub → fix → zweryfikuj) i zimnej utraty pojedynczego dysku danych.
  Nie rozszerzać dowodów zebranych tu na utratę wielu dysków, cache/mover, ENOSPC
  całej unii czy pełne E2-09/produkcyjną architekturę. Wyniki poszczególnych
  przebiegów (VM, UUID, SHA, receipt) żyją w `tests/infra/tentanas-vm/README.md`
  i powiązanych raportach, nie w tym pliku.

## BPMN processes

`tentaflow-core/src/processes/` (model, parser, runtime, repository, simulation), wire in
`tentaflow-protocol/src/processes.rs` (`ProcessPayload`, append-only, tags by variant name, new
fields `#[serde(default)]`), editor in `www/js/modules/flows-builder/`. Plans and per-package
status: `docs/BPMN_PROCESS_PLAN.md` §10, `docs/BPMN_B3_PLAN.md`.

- A service task never counts as done without an explicit activity result: a run whose result
  block did not execute is an error (`ACTIVITY_RESULT_NOT_PRODUCED`). Service invocations are
  durable (`bpmn_service_invocations`: prepared → may_have_executed/uncertain → observed →
  accepted), so a result observed after the activity closed is neither re-executed nor lost.
- Process requests are assembled in `www/js/protocol/codec.js` through `processFrame`, not in
  `requests.js`.
- **Simulation** runs on a PRIVATE in-memory database built from a per-process template, with a
  virtual clock and deterministic ids (`SimulationIdSource`); it writes no `audit_log` rows and
  never touches production state. Production functions used by it are split into `*_in_tx`
  parts that take an injected clock, id source and `SimulatedDelivery`; the production wrappers
  must stay behaviourally unchanged. Published versions of called processes are read from
  production ONCE at Start and pinned into the private DB. `ExecutionMode::RealExecution` is
  deliberately refused (`SIMULATION_REAL_EXECUTION_UNSUPPORTED`) - the production executors are
  bound to the production DB; do not add it without an owner request.
- Simulation limits have stable codes: scopes 32, repetition groups 32, occurrences 128,
  instances per call tree 8 (`SIMULATION_SCOPE_LIMIT`, `_REPETITION_LIMIT`, `_CALL_LIMIT`,
  `_CALL_PIN_UNAVAILABLE`, `_CALL_UNSUPPORTED`); `SIMULATION_HORIZON_REACHED` bounds Advance.
- TRAP: `dispatch/processes.rs::error()` routes by message substrings ("not found", "Query
  returned no rows"); a simulation refusal whose text contains them loses its code. Downcast
  simulation error types FIRST.
- TRAP: `timers.rs` inserts `timer_fired` at event index 0 and must shift every stored event
  index (`create_signals[].source_event_index`, activity IO index fields); a new stored index
  needs the shift and a test.

## Analytics (dashboard)

`www/js/modules/analytics.js` + `www/css/analytics.css` (screen id `analytics`, nav `nav.analytics`) is
the ONLY usage/metrics screen - it replaced `model-metrics.js` and `token-usage.js`. Tabs: overview /
users & groups / models / nodes & services / limits / billing; sticky filters (period + node + model)
auto-reload; row click = drill-down in the same tab with a breadcrumb. Data comes ONLY from
`model_metrics_rollup` (`ModelMetricsBody`); `token_usage_daily` is the AI-gateway enforcement source,
not a UI source. Quota/lease editing stays on `TokenUsagePayload` (`TokenQuotaWire.used_tokens` is
computed from the rollup). Wire rows carry Core-resolved names (`display_name`, `subtitle`,
`member_count`, node `last_seen_at`; `group_by=group` is keyed by group id, `group_by=hour` exists) -
the UI never shows a bare UUID/64-hex as a title. `group_by=account` is a dimension of that same
rollup (`account_id`, part of the hashed row id; the reserved key `(no account)` is gateway traffic,
never an account) and its rows are decorated from `provider_accounts` like any other dimension. Node liveness = the later of
`sync_nodes.last_seen_at` and `peer_persisted.last_seen_ms` (mirrored into `sync_nodes` by the peer
registry writer); the local node is always "now". Numbers use `fmtCompact` (`12,4 tys / 121 mln`,
exact value in `title`), billing always exact (`fmtExact`/`fmtCurrency`) - helpers in `www/js/utils.js`.
Charts: `TfCartesianChart` (tooltip + crosshair on by default, one-time transform/opacity entry
animation honouring `prefers-reduced-motion`, stacked rounded tops, `narrow` slicing, tone `accent`
= `--tf-accent-3`). i18n namespace `analytics.*` must stay key-identical across all five locales.
E2E: `tests/e2e/analytics.spec.js` (fixture `tests/e2e/fixtures/analytics-seed.sql`).

Billing = `row_cost` in `dispatch/model_metrics.rs` over `DbModelPricing{prompt_per_1k,
completion_per_1k, embedding_per_1k, audio_per_min, image_each}`. Completion tokens come 1:1 from the
backend `usage` (streams force `stream_options.include_usage` upstream), so reasoning/thinking tokens
are billed at the completion rate - Core never estimates tokens. A successful chat/embedding call
without backend `usage` increments `model_metrics_rollup.usage_missing_count` (never for errors) and
the UI shows "cost incomplete: N requests without token data" next to `missing_pricing`; a backend
returning `usage: None` must be fixed at the backend (Codex parses `response.completed`). A
provider-CLI delegation row (`backend = CLI_DELEGATION_BACKEND`, `db/models.rs`) is NEVER priced from
`DbModelPricing` and always reports `missing_pricing`: the CLI bills a subscription, and the one
amount the provider did quote (`session_runs.cost_usd`) is node-local workspace state, not rollup.

## Admin Scheduler

`tentaflow-core/src/scheduler/`, state in SQLite (`scheduled_jobs`, `scheduled_runs`). Runs
addon tools via `AddonManager::call_tool`; the dashboard talks to it over the binary protocol
(`SchedulerBody`), not REST. Modes: `once` (RFC3339), `interval` (`30m`/`1h`/`1d`), daily
`cron` (`minute hour * * *`). UI in `www/js/modules/scheduler.js` (admin-only).

## Dashboard Settings

`Settings → Dostępy zewnętrzne`: external secrets (`hf_token`, `ngc_api_key`, container
registries) saved via the binary protocol with `is_secret`; listing returns `<redacted>` for
non-empty secrets. The vLLM recommender uses the stored `hf_token` to fetch `config.json` from
gated repos without persisting the token in the deployment config.

## Projekty

`tentaflow-core/src/project_studio/` (directory name only; the module is "Projekty") - native core module (NOT a WASM addon). Registry
(projects, members, creator grants, chats, notifications, `project_schedule_hints`) in
`<data>/projects.db`; per-project content in `<data>/projects/<id>/{project.db, files/<sha256>,
vectors/}` behind a bounded pool cache (`project_db.rs`: LRU max 16 open pools + idle sweeper,
migrations on every open, strict `validate_project_id` path guard, `checkpoint_all` at
shutdown). UI `www/js/modules/project-studio.js`, apps-home tile `projekty` WITHOUT
`requiresPowerUser`.

**Wire contract.** One `MessageBody::ProjectStudioBody(ProjectStudioPayload)`, currently 248
variants - strictly append-only (ciborium tags by variant NAME: never rename or reorder; golden
test `project_studio_wire_golden`). There is **no** 256-variant cap - that claim, still repeated
in a few file headers, is wrong on both counts: the dependency is ciborium 0.2.2 (there is no
0.8), and `MessageBody` ships well over 256 variants. Tags are NAMES, proved by
`events::tests::message_body_is_tagged_by_variant_name`. So the binding rule is **never rename a
variant** - a rename silently breaks every deployed peer while round-trip tests stay green.
A new feature still belongs in a NEW sub-enum, for readability, not for capacity. Struct FIELDS
are append-only the same way - add with `#[serde(default)]` so peers that omit them still decode.

**Permissions.** Migration 119: `project_studio.read` (all roles) + `project_studio.admin`
(org_admin). Creating a project needs a per-user grant (`project_creator_grants`); in-project
roles owner/manager/editor/tester/viewer. Non-members get uniform NotFound (no existence leak);
an archived project is read-only (`require_active`). Chats are private per user - every chat
query is hard-filtered by `user_id`, with no admin bypass.

**Knowledge scope** (`services/knowledge/`). A run that reads or writes a knowledge base (project
chat turn, project ingest, a question an agent asks a source) carries ONE `KnowledgeScope` in
`ctx.knowledge`. Only Core mints it, at the entry point and after the access check:
`for_project` (read, as the user - a refused and a missing project fail alike) and
`for_project_ingest` (write, used only by the job runner, which re-checks access before every
file). Its fields are private and it has no `Deserialize`, so `envelope.meta`, a block config, a
tool argument or an addon can neither forge nor widen it; the model never picks the bound
source. The scope also carries the project's model hint (blocks opt in with
`knowledge_model: true`; there is no `meta["project_model"]` any more) and the TentaGraf search
switch. Knowledge tools are `core.knowledge_list` / `_sources` / `_search` /
`_file_summaries` / `_digest` and the flow tool `flow.knowledge_ask`; a tool may name another
source only by an opaque `KnowledgeHandle` (`project:<id>`), checked as the acting user like the
bound one. Source metadata (files, summaries) is read through `KnowledgeCatalog`, never from the
Projekty storage directly. Migration v218 renamed the old `core.project_*` tools, the
`project_knowledge` block (now `knowledge_search`, config `source`) and the flow tool target
(`knowledge`); `SCHEMA_VERSION` 33 keeps an un-migrated node out of the mesh, and the sync
materializer runs the same v218 rewrite (`knowledge_agent_params` / `knowledge_agent_prompt` /
flow rewrite) on every replicated flow, flow version and agent, because operations captured
before the upgrade still carry the old names. A new rename of a replicated name needs the same
materializer step.

**Several sources in one question.** `flow.knowledge_ask` with more than one source runs the
search flow ONCE with a `KnowledgeSet` (minted only from `KnowledgeScope::for_project` scopes) in
`ctx.knowledge_set`, never beside `ctx.knowledge`. `storage_scope` refuses a run with a set
bound, so a single-store block fails instead of reading one project as if it were all of them;
only `vector` search, `rag_accumulate` / `rag_finalize` and the knowledge tools read a set. Every
fragment of such a run carries `project_id` / `project` (dedup, file notes, footnote file names,
`label_hits` / `label_overview` are keyed by project too), the projects' lists are merged by rank
in turns (raw scores of two collections are not one scale), and access is rechecked for every
source after the run - one withdrawn source fails the whole answer.

**Knowledge.** Files the shared ingest flow can parse (prose, office, PDF, scans, images) go
through the project's INGEST flow (`rag_ingest_flow`) with a write scope - one implementation of
parsing, chunking, embedding and `store`, shared with the RAG addon. Only source code (chunked by
lines, line range as `location`) and URL sources stay on the native path (`ingest.rs`), which
writes their passages to TentaGraf itself (`project_studio/tentagraf.rs`: code as isolated
passages, pages with full extraction). Vectors live under scope `ps-<project_id>`
(`project_vector_scope`), namespace `passages` at `<project dir>/vectors`. Jobs: cancel registry +
`log_bus` progress + panic guard + semaphore of 2 concurrent ingests. Upload: the server takes
chunks up to 4 MiB and caps neither file size nor file count; the dashboard sends 512 KiB chunks
because a 1 MiB chunk plus its CBOR envelope exceeds the 1 MiB binary-WS frame limit.

**File summaries** (`summary.rs`, table `file_summaries`, migration 7). After a job every ready file
gets ONE summary (≤ 8192 tokens, alias `rag-llm`) written in the background. Nothing larger than
`MAP_INPUT_CHARS` (~16k tokens) goes to one model call, so a 32k-context model suffices: a long document
is cut into windows, each is summarised, the partials are folded level by level, and a document needing
more than 24 windows is covered by evenly spaced ones (`coverage_pct` says how much). A reply cut off by
its token cap is retried shorter, never stored. Agent tools `core.knowledge_file_summaries` (list /
random / by id) and `core.knowledge_digest` (folds many summaries into one text of a requested size);
a run that read a source as a whole sets `meta["rag_overview_done"]`. Summaries are keyed by file
sha256, so a re-ingest of unchanged content keeps them.

**Chat and RAG flows.** A project chat turn runs the project's SEARCH flow by id
(`project_studio/rag_settings.rs`: settings `rag_search_flow` / `rag_ingest_flow` /
`project_model`, each falling back to the factory flow or to the flow's alias), with the envelope
from `search_envelope` and the scope minted by the handler. The two RAG flows
(`flows/rag/{ingest,agentic}.flow.json`, seeded by `seed_platform_rag_flows`; the search flow is
`core:rag-agentic`) are FACTORY flows, not system flows: editable, never overwritten once edited
(a row still equal to its `<id>-factory` version row follows a new binary's graph), restorable
through `factory_flow_json`. First `rag_followup` (agent `rag-dopytanie`, reasoning off) routes a
message whose session holds earlier answers: one call over the whole conversation (opening question
never dropped, newest turns whole) writes `meta.rag_followup`. `continue` skips the search through a
`condition` into `join`; the context is every passage the session's answers cited
(`citations_json`, newest first, deduplicated) plus those answers, their footnotes relabelled to the
new `[F#]`. `search` puts a self-contained `rag_search_query` in the payload (embeddings, BM25,
TentaGraf, reranker, `rag-badacz` read it) while `rag_original_question` stays what the answer refers
to. No session, no earlier answer, a `KnowledgeSet` run, no cited fragment
or an unreadable decision = plain search with the message, never a failed turn. Budgets of
`rag_followup`, `rag_finalize` and `conversation_history` come from the window of the model they
feed (`window_agent_id` + `window_share`; `context_tokens` replaces the window as given; a fixed
limit only caps) - never from an assumed 32k. The search is a loop region entered by
`rag_subqueries`: agent `rag-rozbicie` turns the question into at most 4 self-contained queries (the
original always first; one matter = one query; an unreadable answer or failed call = the question
alone), and each round runs `embeddings` → `vector` dense+BM25 [+TentaGraf] → `reranker` →
`rag_accumulate` for ONE query, so the reranker scores against that part, not the whole question
(a two-part question used to lose the weaker part's fragment at the cut). `rag_accumulate` gives
every query its own share of the passages, interleaved, and `rerank_top_score` is the WEAKEST
query's top score; with one query the flow behaves exactly like a single search. A `condition`
on `rerank_top_score` answers straight from those fragments when that score is sure enough,
otherwise agent `rag-badacz` (tool harness flow, `core.knowledge_*` tools, `on_error: continue`:
a failed researcher leaves the fragments already found, a cancelled run still fails) adds what is missing;
then `rag_finalize` → `conversation_history` → agent `rag-odpowiedz` → `output`. The answer gets
ONE user turn for the current question: file notes, earlier answers and fragments first, the
question LAST (Gemma's sliding window reads a question before 13k characters of fragments badly);
the chat stores the message before the run, so the history node's `turn_in_payload` drops that
stored copy, and the earlier turns stay a byte-stable prefix. The old
agent-less search flow (`core:rag-query`: planner, judge, answer check, repair round, graph
seed/facts blocks) was retired by v217: its row stays as an unpublished draft because
`flow_executions.flow_id` has no cascade; a user flow still using one of its blocks fails
validation by name. Passages reach the model as fenced DATA (prompt-injection guard); citations
persist in `conversation_messages.citations_json`, and the chat and a `flow.knowledge_ask` call
both end in `citations::finish_answer`. `flows.is_system` (migration 118): system flows are
non-editable/non-deletable via the protocol, and sync NEVER trusts the wire `is_system` flag
(coerced to 0) - the local seed is the source of truth.

**Footnotes** (`project_studio/citations.rs`). The context numbers every fragment in one list -
vector, BM25 and TentaGraf hits alike - under a
header whose only bracketed text is the label (`=== Fragment [F2] - plik: … ===`); a model
copies whatever else stands in brackets there as a "citation", and the label carries a letter
because a bare number is also what a numbered list in the text looks like (a model cited `[6]`
for list item 6 in a context of five fragments). The stored answer shows plain `[n]`. Before a chat answer is stored,
`settle` checks each bracketed reference (`[F2]`, `[F2, F5]`, or a bare number) against the
fragments the model was given: a number outside the list is removed, a reference by file name becomes its number, `[robot]`-style text
and markdown links are left alone. The stored `citations_json` holds only the cited fragments,
each with its number under `n`, and the `citations` stream chunk carries the corrected text.

**No figure gate on answers.** Nothing compares the figures of an answer with the fragments by
pattern: a sum, a difference, a count of days or an amount written with another thousands
separator stands in no fragment and is right. The removed check replaced correct answers of a 31B
model with a refusal. Getting figures right is the model's reasoning - prompts and fine-tuning -
not a regex in the harness.

**Flow runs on the Events log.** Every block reports start, end and input/output - members of a
loop round too, once per round (`execute_subdag`); the region's entry is the exception, its id
already spans the region. A model or embedding call a block makes by itself is a step of its own,
id `<block>/<what>#<n>` (`tentagraf_openie/<step>#<fragment>`, `tentagraf_build/embeddings#<n>`,
`<vector block>/tentagraf_filter`). A top-level ingest is
recorded because `execute_ingest` gives it `flow_depth` 0 (`begin_run` skips depth > 0). The
timeline pairs step rows by NODE ID, not by type, and a failed step keeps no duration.

**TentaGraf** (`services/tentagraf/`, blocks `tentagraf_openie` → `tentagraf_build`). The
knowledge graph of a source lives in `tg_*` tables INSIDE the source's own database
(`project.db` migration V8, `schema.rs`), never in a file of its own, so deleting a file and its
graph contribution is one transaction (`tg_documents.doc_id` → `source_files` ON DELETE CASCADE),
coverage is one JOIN and the archive snapshot carries the graph. There is no graph engine in the
build any more (Cozo, the `graph` feature, graph host functions and addon graph collections are
gone; v219/v220 dropped the old project graphs and collection files after commit). Invariants:
- A passage IS a stored fragment, under the same `ref_id` as its dense/BM25 vector, and its
  vector is the fragment's dense vector from `embed` - one embedding space, one id set. A graph
  naming a passage no search returns is a bug.
- Both blocks stand BEHIND `store`, not beside it: the executor aborts every branch at the first
  failing block, so a parallel graph branch could cut the vector write short. A failing
  `tentagraf_*` block therefore leaves the file stored and searchable (dense/BM25 intact): the
  file is ready, its graph is recorded failed (`mark_file_failed`, no partial graph), and the job
  ends `failed` with "TentaGraf failed for N of M file(s)". A graph error caused by an
  unavailable backend is retried like any outage.
- When `store` rewrote a file without a graph (switch off, graph failed, run cancelled), the
  file's old graph row is withdrawn (`withdraw_stale_graph`, also in `tentagraf_build` with the
  switch off), so the graph never claims to cover text the index no longer holds.
- OpenIE: one entity call, then one triple call conditioned on that list, per fragment (agents
  `tentagraf-encje`, `tentagraf-trojki`); answers are cached by (sha256 of the fragment text,
  extractor identity incl. `PARSER_VERSION`) BEFORE normalization, so a re-ingest of unchanged
  text calls no model. An unreadable answer gets one repair call and is never cached. A call
  that timed out or failed on its own (`FragmentCallFailed`, sorted by `fragment_call_error`)
  costs only its fragment, counted as unreadable without a repair call; an outage or a stopped
  run still fails the block.
- Writes: every mutation of a store runs under its process-wide `write_gate`, taken BEFORE any
  transaction; embeddings and the synonym KNN are computed under the gate but before
  `BEGIN IMMEDIATE`, so SQLite's write lock (shared with every other write to `project.db`) is
  held only for the inserts.
- The ingest switch is the project setting `graph_extraction` (`meta["tentagraf_enabled"]`,
  absent = ON); without a write scope (RAG addon ingest) both blocks are a free pass-through.
- An archive imported under another embedding model marks the graph `stale_embeddings` and
  starts a re-embed (`invalidate_foreign_vectors`); a stale graph is not searched.

**Word search** (`services/vector/lexical.rs`). The `store` block writes a sparse BM25 vector
beside every fragment's embedding and `vector` op `search` with `lexical: true` fuses both lists
by RRF (`doc_vectors::search_namespace`, which turns the fusion score into the distance every
reader of a hit list expects). The fusion runs in Rust (`fuse_weighted_rrf`, rank from 1,
`w / (60 + rank)`, ties by dense rank then `ref_id`), not inside zvec: zvec's RRF has no list
weights and cannot take a list from outside the store. Dense and words at 1/1 order exactly as
zvec RRF(60) did (`rust_fusion_orders_like_zvec_rrf`). zvec's C API takes a sparse query only in
a multi-query of 2+ sub-queries, so `Collection::sparse_search` runs the same sparse query twice
under RRF - identical lists keep the sparse order; do not "simplify" it to one sub-query.
Dense search alone did not put a tax-scale table among the first
50 of 388 fragments of two statutes. The backend keeps no corpus statistics, so IDF is taken
over the fragments of ONE document and baked into the stored weights; a question carries plain
term weights. A collection has the sparse field from its creation or never: `store` replaces a
namespace created without it only once it holds nothing, so an older project gains word search
when all of its sources are removed and added again, and until then is searched by meaning only.

**TentaGraf in search** (`services/tentagraf/retrieve.rs`, `csr.rs`, `ppr.rs`). The project
switch "Wyszukiwanie z TentaGrafem" (`rag_settings::TENTAGRAF_SEARCH_SETTING`, default ON, absent = on) is
read when Core mints the `KnowledgeScope` (`tentagraf_search()`); the `vector` block with
`tentagraf: true` (agentic flow's `retrieve`) then adds the graph's passage list at
`tentagraf_weight` (0.5). With the switch off not one `tg_*` row is read. Steps follow
HippoRAG2: facts min-max scored against the question, top 5 to agent `tentagraf-filtr` (`…009d`),
an empty filter = empty list, entity seeds `score / |P(x)|` averaged, top 5; passages hold a
FIXED share of the reset mass (`passage_mass_share` 0.5), not 0.05 each, so a big corpus does not
turn PPR into dense order; PPR damping 0.5 with dangling mass back to the reset. A kept fact maps
to a candidate by normalized words or a unique pair of ends - an invented fact never seeds. A
graph not `ready` (incomplete, failed file, stale vectors) or in another embedding space is
skipped with `meta["tentagraf_skipped"]`; a question vector without the `embeddings` block's model
stamp is skipped too - an equal dimension does not prove one embedding space. The graph is cached per (source, store_id,
graph_version), 4 sources / 256 MiB LRU. Graph-only passages get their vector-index fields
through `doc_vectors::fetch_fragments` (filtered search, the block's filter ANDed).

**Fragments and their place** (`services/document/outline.rs`, block `chunk` with `context`).
The outline is read from the text (title, chapter words, `Art. N` / `§ N`, numbered and lettered
items that open a sub-list; quoted wording is content, with recovery when the extraction lost a
closing quote). `outline::split` gives every provision - an article, or an item that opens
a sub-list - a fragment of its own (plain items and lettered sub-items stay with it, a heading that
only introduces its list goes with the first provision, a longer one is cut by sentences) and every
fragment starts with one `# A › B › C` line. A fragment is named and embedded for what it starts
with: two provisions sharing one hid the tax scale and the entry-into-force article from both the
search and the reranker. `lexical.rs` gives the terms of that line a weight floor, because the
per-document IDF takes a document's own title to zero. PDF text (`rasterize.rs`) drops running
headers/footers and lays glyph columns out as `| a | b | c |` rows; a flattened table was misread.
The reranker block's `keep_top` keeps the first K hits of the search order whatever the model
scores. The Qwen3 reranker bundle carries its own instruction: the model card's "web search"
one scored 34 of 50 same-topic fragments at 0.9 or above.

**Gemma prompt format** (`routing/chat_template.rs`) writes `<bos>` itself - the MLX tokenizer
does not add it to an already formatted prompt, and a 12B without it reads a fraction of the
input - and opens the answer with the empty reasoning channel when the model's own
`chat_template.jinja` does (`closed_thought`). The MLX bridge takes `repeat_penalty` from core
(service `default_repeat_penalty`, 1.0 = off; a fixed penalty cut JSON lists short), masks the
model's `suppress_tokens` and streams the RAW text, reasoning markers included: core
(`mlx_swift_bridge.rs`, markers from the model's `soc_token`/`eoc_token` or `<think>`) splits the
channel into `reasoning_content` beside the answer, on macOS and iOS alike, so a thinking model's
reasoning is returned as reasoning, never dropped nor mixed into content. mlx-swift
(PrismML fork) and mlx-swift-lm are pinned as a pair in FOUR places: `MLXBridge`, `KokoroBridge`,
`vendor/MisakiSwift` and the iOS Xcode project.

**Agent generation** (`generation.rs`) does NOT parse a "return JSON" answer - the agent writes
through a DURABLE SINK, builtin `core.project_case_save`. The target project/generation is not a
tool parameter but a server-minted binding in `envelope.meta["ps_generation"]`, injected via
`AgentRunManager::spawn` extra_meta, so the model can never redirect output elsewhere. Each case
is validated at save; a rejection is a `[TOOL_ERROR]` scoped to THAT case and the model repairs
it. Terminal watcher via `await_run` (30 min budget) + lazy reconciliation after restart.

**Manual testing.** Cases are versioned (`test_case_versions`, append-only) under optimistic
locking - ONE conditional `UPDATE … WHERE current_version = expected`, so a stale editor loses
instead of overwriting. A run SNAPSHOTS the case into `test_run_items`/`test_run_steps`, so a
later edit never rewrites history; a pool item is claimed by a single atomic
`UPDATE … RETURNING`.

**Automated testing.** Service `test-runner`
(`tentaflow-containers/tools/{_services,docker,python}/test-runner`, FastAPI, port 8093,
pytest/Playwright/Locust/httpx in killable subprocesses). The per-run host allowlist is enforced
INSIDE PYTHON - `executor/sandbox_net.py` wraps `socket.getaddrinfo` plus connect/sendto before
untrusted code is imported; the container itself runs `network_mode=bridge`. Core hardens it
with `SandboxLimits::test_runner` → bollard `HostConfig` (read-only rootfs, two tmpfs,
4 GiB / 2 CPU / 512 PID, `cap_drop: ALL`, `no-new-privileges`), applied only when
`engine.id == "test-runner"`. A PER-RUN sandbox is DEFERRED, hence: a unit case carrying
`build_profile_ref` becomes item 'blocked' (it would silently degrade to pytest in an empty tree
and report green), and a runner reporting `isolated: false` is refused unless an admin flips
`project_studio_allow_unisolated_runner`.

**Environments** (`environments.rs`) invert the `web_research` SSRF rule: a PUBLIC target is
auto-approved, a private/LAN/loopback one queues for an admin. The class is computed over EVERY
resolved address of EVERY allowlist host (one LAN entry makes the environment private; an
unresolvable name counts as private) and is RE-CHECKED at submit (`recheck_private`) - DNS may
move to 127.0.0.1 long after approval. The secret is SettingsCipher-encrypted, decrypted at
exactly one place (the submission body, never logged) and scrubbed from stored artifacts.
Sources: git clone via the system binary (a `repo_url` reaching a private address is a HARD
refusal - code sources have no approval queue), ZIP (`enclosed_name`, symlink refusal,
entry/byte budgets enforced while writing) and OpenAPI parsed by our own generic `paths` walk
(NOT `openapiv3`, which rejects a whole document over one non-conformant field).

**Schedules** ('once' RFC3339 / 'interval' / daily cron in an IANA zone via chrono-tz, DST
resolved explicitly) fire from a 30 s loop that never opens a project speculatively: the
registry `project_schedule_hints` (`next_run_at` per project, NULL = nothing pending) lets ONE
query pick due projects, otherwise every tick would thrash the 16-pool LRU. A due schedule is
claimed BEFORE firing by a conditional `UPDATE … WHERE next_run_at IS <stale value>`, and the
tick also runs `auto_runs::reconcile_running`. Gate outcomes are not interchangeable: 'blocked'
(missing/unapproved environment - an admin decision) and 'skipped' (previous run open, archived,
nothing executable, no runner) never advance the failure breaker; 5 consecutive 'error' outcomes
set `auto_disabled` (resume is manual only).

**ML Studio link** (`ml_link.rs`): ONE-WAY project→ML permission mirror (5 project roles →
editor/viewer). It acts as the ML project OWNER and records what IT granted in a project setting
(`ml_link_granted:<link_id>`), so it never revokes someone else's membership. The Power-User
wire gate is not waived; the 10 READ handlers in `dispatch/ml_studio.rs` are
`#[policy(UserSession)]` because each carries its own membership check (every MUTATING ML
handler stays `PowerUser`).

**Export/import** (`archive.rs`): the db snapshot is `VACUUM INTO` after a TRUNCATE checkpoint
(a plain file copy would archive a file missing its own `-wal` commits); the snapshot blanks
both `secret_enc` columns, resets every environment to 'pending' and DISABLES every schedule.
The manifest carries per-file sha256, verified after extraction; import enforces
`enclosed_name`, refuses symlinks, whitelists entry prefixes and caps entries/bytes. Vectors are
moved verbatim ONLY when the `rag-embeddings` alias resolves to the SAME target model and the
metric/dim/field fingerprint matches - otherwise the import re-indexes from archived blobs.

**UI conventions** pinned by `mockups/projekty-20260723/`: one toolbar row (searchbox + selects,
primary action right-aligned via `.ps-toolbar-spacer`), a `.ps-table-footer` summary under every
list, two-line table cells (`tf-table__cell-title` + `tf-table__cell-sub` with a readable detail), and
KPI rows built from full `tf-stat-card`s in `.ps-kpi-grid`. Lists never show an id, not even a short
one: a linked item goes by its name, or by a neutral "unavailable" text when it has none to show.

## Documents (DOCX / PPTX / XLSX / PDF)

`tentaflow-core/src/documents/` writes files in-process on every platform (iOS and Android
included): PDF and chart PNGs through Typst, XLSX through `rust_xlsxwriter`, DOCX and PPTX
through our own OOXML writer over the client's .dotx/.potx (`ooxml.rs` owns the zip, content
types and relationships). There is ONE format-neutral spec (`spec.rs`), and `parse` reports
every problem with its path. Agents and LLM flow blocks write Markdown instead (`markdown.rs`),
which becomes that same spec: an e4b Gemma broke the nesting of a three-row JSON table but
writes Markdown reliably. Charts are a ```chart fence, KPIs a ```kpi fence. In a deck, `## `
is a slide; in a workbook, a table is a sheet.

- The look belongs to the organization: a brand kit per org plus purposes ("Raport",
  "Prezentacja", ...), each with formats, instructions for the model and an optional template
  per format. Only DOCX/PPTX take a template; XLSX and PDF take their look from the brand
  kit alone. Brand kit, purposes, templates and their files replicate through the Sync Ledger
  (`core.document_*`, file bytes as `document-file:<sha>` blobs routed to the row's targets).
  Generated files are node-local (`generated_documents` + `<data>/documents/generated`).
- Fonts travel inside DOCX and PPTX (`fonts::families_to_embed`: uploaded fonts after the
  admin's license confirmation, the bundled default family only without a template). Word
  reads them as ECMA-376 obfuscated TTF (`.odttf`), PowerPoint ONLY as Embedded OpenType in an
  `application/x-fontdata` part (`fonts::eot`, uncompressed, TrueType outlines; a CFF font is
  left out of a deck). One form in both files makes one of the two apps ignore the font.
- A template is validated (`template_report`) BEFORE `put_file`; uploads are staged in
  memory and committed by a second request, so a partial file never enters the replicated
  store.
- Generation is gated by the purpose's groups (empty = everyone). A run without a user may
  use only open purposes. Template and brand editing is admin-only.
- A chat answer gets its files through `ChatStreamEnd.documents` (looked up by user, session
  and the turn's start time). A turn whose only output is a file is a valid answer.
- Migration 233 appends `core.document_purposes` / `core.document_create` to the `general`
  agent whatever its tool list looks like by then, ONCE per database, so a tool an admin
  removes later is never put back.

## Compliance Core

`tentaflow-core/src/compliance/` - shared core layer for GDPR/RODO, AI audit, retention, ROPA,
DSAR, consents, DPIA, breach register. Migration `compliance_core_foundation` creates the
canonical tables and seeds per-org defaults; UI-visible text uses `*_translations` fields
validated by `json_valid` (seed must include at least `pl` + `en`). `compliance_ai_events` holds
one AI call/session and links to the `audit_log` chain via `audit_log_id` (prompts, responses,
sources, tool calls stay in dedicated compliance AI tables). `AiGateway` is the central entry
for blocking + streaming chat and addon `llm_generate`. AI-audit retention resolves via
`compliance_retention_policies` and cannot be shorter than 183 days. Admin protocol:
`MessageBody::ComplianceAdminBody` + `tentaflow-protocol/src/compliance.rs` (CBOR carries
summaries, never prompt/response bodies). Access needs `compliance.read`; `org_admin` and `dpo`
also get `compliance.write`.

## Native libraries

**Versions live in ONE file: `scripts/versions.env`** - every native library ref and its SHA-256
checksums, the NVIDIA runtime wheels, WASI SDK, GStreamer, CUDA toolkit, Vulkan SDK and the
NativeAOT-LLVM compiler. bash reads it through `scripts/lib/versions.sh`, PowerShell through
`scripts/lib/windows.ps1`, the C# addons through `tentaflow-core/addons/Directory.Build.props`.
No script carries its own default version or checksum table. An env var of the same name
overrides one run, and an overridden version refuses to download without its overridden
checksum (`pinned_checksum`). Rust crate versions stay in the root `Cargo.toml`.

Build: `scripts/native-libs/build-all.sh` (Linux/macOS; `--edition slim` = zvec + pdfium only),
`build-all.ps1` (Windows, see below),
`build-all-android.sh` (NDK cross-build → `native-libs/android-{arm64,armv7,x86_64}`). Update
sources with `--update` / `-Update`. Platform layout: `include/`, `lib-static/`, `lib-dynamic/`,
`manifest.toml`; static is preferred, dynamic libs are copied next to the binary by
`tentaflow/build.rs`.

- **Nothing under `native-libs/<platform>/` is committed** (Git LFS was abandoned - it exceeded
  limits and blocked push). Everyone builds locally; `.gitignore` keeps only `README.md`.
- Downloaded sources go OUTSIDE the repo to `TENTAFLOW_NATIVE_CACHE` (default
  `${XDG_CACHE_HOME:-$HOME/.cache}/tentaflow-native-libs`) - **not `/tmp`**: a RAM tmpfs
  truncates extraction on small-RAM machines → CMake "Parse error … bad character".
- llama.cpp: `LLAMA_CPP_REF` from `scripts/versions.env`, so everyone shares one prebuilt
  (`vendored` builds the old in-tree copy). Variant via `LLAMA_CPP_NATIVE_VARIANT` (default
  `multi` = cuda + vulkan + cpu on a Linux/Windows machine with a VISIBLE NVIDIA GPU, otherwise
  vulkan + cpu). Apple is a separate branch entirely - macOS/iOS resolve to **metal** and nothing
  else, so none of the CUDA/Vulkan rules below apply there.
  **There is no HIP/ROCm build target anywhere in this repo**: NVIDIA runs on CUDA, AMD and Intel
  run on the portable Vulkan backend. That is deliberate - CUDA and HIP ggml backends can NEVER
  share one static object (same symbols, one `ggml_backend_cuda_reg`), so supporting both turned
  "which driver answered at build time" into a different artifact. A CUDA toolkit alone is NOT the
  signal either: a box that keeps `/opt/cuda` with no NVIDIA card in the slot builds vulkan. Force
  a backend with `LLAMA_CPP_BACKENDS=cuda|cpu|vulkan`. The
  build scripts find `nvcc` outside PATH (`/usr/local/cuda`, `CUDA_HOME`)
  and wipe a variant's `lib-static`/`lib-dynamic` dirs before install so a stale
  `libggml-cuda.a` cannot get linked next to a fresh `libggml-vulkan.a`. Local patches, when
  there are any, come from `scripts/native-libs/patches/llama-cpp/`. The Vulkan backend is
  detected by `glslc` (SDK), never by `vulkaninfo`, which every GPU driver ships.
- Whisper autodetection on Linux/Windows follows the same rule (`WHISPER_CPP_BACKENDS`); on Apple
  it is metal, and `inference-whisper` is not linked there at all.
- CUDA NV12/RGB preprocessing for the zero-copy ORT path is opt-in via `gpu-cuda` or
  `vision-cuda`; a plain AMD/Intel build never invokes `nvcc` and preprocesses on the host. The
  portable WGPU/Vulkan backend is Burn's default for the main vision pipeline
  (`inference-supertonic` no longer forces ORT for vision), while `gpu-cuda` keeps the
  ORT/TensorRT/CUDA path on NVIDIA.
- Android specifics: GGML builds use `GGML_OPENMP=OFF` (no `libomp.so` runtime);
  `build-rust.sh` detects the NDK, picks ABIs from the attached phone via `adb`
  (`ANDROID_ABIS=auto`, `all` for everything), fetches the GStreamer Android SDK, and copies
  `libwhisper_tf.so` + `libc++_shared.so` into `app/src/main/jniLibs/<abi>/`.
  `tentaflow-mobile/android/gradlew` bootstraps Gradle 8.2.1 (+ Temurin JDK 17 when the system
  Java is too new). `tentaflow-mobile/core/build.rs` links the static GStreamer archives
  (`ffi`, `pcre2-8`, `gmodule-2.0`, `iconv`, `intl`) so `libtentaflow_mobile.so` has no
  unresolved `ffi_type_void` at `dlopen`.

### INVARIANT: symbol isolation (MANDATORY for every vendored native library)

Every self-contained native library (whisper, zvec, …) MUST export ONLY its own public API
(`whisper_*`, `zvec_*`) and HIDE everything bundled (protobuf, abseil, RocksDB, Arrow, ggml).
Otherwise two copies of the same C++ library (e.g. protobuf in zvec AND in the binary's ONNX
layer) interpose through the Linux dynamic linker and corrupt the heap during static init
(`corrupted size vs prev_size`, crash before `main`; macOS's two-level namespace protects it,
but we isolate anyway).

Mechanism: Linux `-Wl,--version-script` with `{ global: <name>_*; local: *; }`; macOS
`-Wl,-exported_symbols_list` with `_<name>_*`; Windows `.def`. See `scripts/build-zvec.sh` and
`build-whisper-cpp.sh`.

TRAP: deploy runs the binary with `LD_LIBRARY_PATH=target/<profile>`, which outranks the rpath
to the vendor dir - `tentaflow/build.rs` MUST copy the fresh vendored `.so/.dylib` into
`target/<profile>` (full copy, not a hardlink), or the stale copy shadows the new one.
Verify: `nm -D --defined-only <so> | grep -ic protobuf` = 0.

whisper is the reference case: whisper.cpp and llama.cpp always coexist in the binary (every
`gpu-*` feature pulls `inference-llamacpp`) and each vendors its own ggml version under
identical `ggml_*` symbol names. whisper + its ggml are linked into one isolated
`libwhisper_tf.so` (ggml_* hidden), `whisper-rs-sys/build.rs` links that dylib dynamically, and
`tentaflow/build.rs` copies it flat next to the binary (`$ORIGIN`).

### INVARIANT: one ONNX Runtime per process on Linux

On Linux the process holds exactly ONE ONNX Runtime: the shared `libonnxruntime.so.1` of
`ONNXRUNTIME_REF` that `build-onnxruntime.sh` provisions. Prebuilt ORT comes ONLY from Microsoft's
NuGet packages (`Microsoft.ML.OnnxRuntime` for headers + CPU runtimes, `.Gpu.Linux`/`.Gpu.Windows`
for x64 CUDA 13), since the microsoft/onnxruntime GitHub releases are gone; there is no CUDA 12
build any more, so a CUDA 12 GPU request is refused. sherpa-onnx is built against it
(`SHERPA_ONNXRUNTIME_LIB_DIR`, so `onnxruntime` runs before `sherpa-onnx` in `build-all.sh`),
`sherpa-rs-sys` links `dylib=onnxruntime`, and `ort` (load-dynamic) is pointed at the object the
loader already mapped (`inference/onnxruntime.rs`), never at another copy found by a directory
search. NEVER link a static ORT beside it: Microsoft's static Linux archive uses the pre-C++11
std::string ABI, its ABI-agnostic templates (`std::__detail::_Scanner<char>`, `Ort::Exception`)
merge with sherpa-onnx's and the binary aborts with `free(): invalid pointer` at OrtEnv creation.
The binary NEEDs `libonnxruntime.so.1`, so a `full` Linux archive ships it under that SONAME.
Verify: `nm -D --defined-only tentaflow | grep -c _ZNSs` = 0, and one `libonnxruntime` in
`/proc/<pid>/maps`. macOS, Windows, iOS and Android still link sherpa-onnx's own static ORT.

### Inference wrappers

`tentaflow-wrappers/` holds our own wrappers for llama.cpp / whisper.cpp, defining the config
contract and the `native-libs` artifact mapping, so we can use upstream features (`mtp`,
`ngram-simple`) that high-level bindings block. The crate has NO tokio dependency.

- `llama_engine.rs` - continuous-batching engine (one model, one ctx, many sequence slots,
  per-slot anti-hang). `SpeculativeMode`: `Off`, `NgramSimple`, `Mtp { n_max }` (self-speculative
  through the model's own MTP/NextN head - no duplicated weights; the scheduler creates a second
  `ctx_dft` on the same model and drives `common_speculative`). Both contexts live only in the
  scheduler thread. KV rollbacks of `ctx_dft` are load-bearing: to `base_pos` after `draft()` and
  to the new free position after acceptance - without them M-RoPE rejects the batch. MTP only
  pays off when the GPU is not saturated (a single or rare stream); with several parallel
  sequences the draft overhead outweighs the gain.
- MTP traps: the model must be loaded with `LlamaLoadConfig.load_mtp` (llama.cpp skips the NextN
  tensors otherwise and the MTP graph aborts on `nextn.eh_proj`); the engine sets it only for
  `Mtp`. Since llama.cpp 1.0 the MTP drafter's destructor calls into `ctx_tgt`, so the
  speculative handle is dropped BEFORE the target context. `common_speculative_process` takes a
  `common_batch`; the C shim rebuilds it from the `llama_batch` just decoded on `ctx_tgt`.
- Anti-hang contract: `submit_with_sink` takes a `Box<dyn EngineSink>` and the scheduler calls
  `sink.try_send` from its own thread (no thread per request). A `Full` token is deferred to the
  slot's `pending`, including the terminal token, and `release_slot` only frees the slot after
  the tail drains - no blocking `send`. `EngineConfig.stream_stall_timeout` (deploy
  `stream_stall_timeout_secs`, default 60 s) is a DELIVERY-PROGRESS deadline: a slot whose
  `pending` never shrinks (consumer alive but mute) is force-released with `FinishReason::Error`,
  so exhausting `queue_capacity` cannot silently wedge admission.
- **Several embedded LLMs stay resident at once.** `InferenceManager` is a registry keyed by the
  model name the router resolves (preset id or repo), one engine instance per model, and
  `LocalInferenceHandler` picks the engine by `request.model` - never "the active one": with a
  single shared engine a second deploy replaced the first model while its name stayed routable,
  and requests for it were answered by the newcomer. Stop/eviction release one model by name
  (`embedded_model_name` derives it from the service row). The MLX Swift bridge is one object
  holding every loaded LLM keyed by model DIRECTORY, so `unload`/`generate`/`modelInfo` carry the
  path; that C signature lives in five places that must agree: `mlx_swift_bridge.rs`, both
  `mlx_swift_init.rs`, `MLXBridge.swift`, and iOS `MLXSwiftEngine.swift` + the bridging header.
  MLX generations are serialized across models (MLX's memory limit is process-global) and a
  model's `memory_budget_mb` is its own: the bridge adds the weights of the other resident LLMs.
  Because of that one lock, the token callback must NEVER park the generating thread: tokens go
  through a bounded channel (256) that is drained WHILE Swift generates (`generate_collecting`;
  draining after the call deadlocked every MLX model once an answer outgrew the channel). The
  callback returns `bool` (same five places): `false` when the receiver is gone or read nothing
  for 60 s, and Swift then stops at that token - dropping a caller's future stops its generation.
- `inference/llamacpp.rs` (`LlamaCppEngine`) plugs the engine into core. The engine lives in
  `RwLock<Option<Arc<LlamaEngine>>>`; `generate`/`generate_stream` take a SHORT read lock, clone
  the `Arc` and release it BEFORE `submit` - no lock is ever held during generation. Core
  supplies `StreamSink`/`CollectSink` over `tokio::mpsc`. `StreamToken` carries real
  `finish_reason` + `error` + `prompt_tokens`, and `generate` measures `tokens_per_second` from
  the first token (TTFT). Deploy params → `EngineConfig`: `n_seq_max` from
  `n_parallel`/`max_concurrency` (default 8), `ctx_per_seq` = ctx_size, `n_batch` = batch_size,
  speculative from `speculative_method`/`num_speculative_tokens`/`size_ngram`/`size_mgram`.
- The engine is generation-only, so `LlamaCppEngine::embeddings` uses a separate, lazily created
  `LlamaRuntime` (context with `embeddings=true`). `LlamaRuntime` is ONLY the embeddings path -
  it keeps `load`/`metadata`/`embeddings`/`tokenize`/`context` plus helpers shared with the
  engine. Full unification is deliberately deferred.
- Smoke tests: `examples/llama_smoke.rs` (`--metadata-only` reads GGUF metadata and detects MTP
  via `*.nextn_predict_layers`; without it, loads through `LlamaEngine`),
  `examples/llama_engine_smoke.rs` (`--speculative off|ngram|mtp`, per-request tok/s, anti-hang
  regressions `--slow-consumer` / `--drop-mid` / `--silent-consumer` / `--queue-overflow`),
  `examples/whisper_smoke.rs`. Core integration test:
  `tentaflow-core/tests/llamacpp_engine_e2e.rs` (`#[ignore]`, env `TENTAFLOW_LLAMA_TEST_MODEL`).
- `inference-whisper` is ALWAYS built on non-Apple platforms (Linux/Windows in
  `tentaflow/Cargo.toml`, Android in `tentaflow-mobile/core/Cargo.toml`) - the `whisper` STT
  engine must exist at runtime there, it is not opt-in. Apple (macOS/iOS) does NOT link
  whisper.cpp (STT goes through MLX-whisper / native Swift); wired per-target via a separate
  `[target.'cfg(...)'.dependencies]` block.
- A llama.cpp deploy from a HuggingFace GGUF repo must name a single `.gguf`
  (`config_json.model_file`) or a preset with `quantization` - the downloader must not pull
  every quantization in the repo.

## tentaflow-infer (FORGE)

Silnik inferencji jest częścią głównego workspace Cargo; jego pakiety nie są
domyślnie włączane do głównej binarki. Warstwa systemowa Rust + **Mojo GPU kernels** (AOT → PTX + manifest, zero Mojo runtime in the server;
ADR-0001). Crates: forge-types/hal (CUDA via cudarc, VRAM arenas, CUDA graphs) / formats
(GGUF + safetensors + NVFP4, CPU golden dequant) / tokenize / kernels (PTX registry + typed
launchers, golden GPU tests) / state (paged KV + radix tree, shared by both paths) / engine
(forward pass, scheduler) / server+cli (OpenAI API).

Docs: `tentaflow-infer/docs/SPEC.md`, `docs/PLAN.md`, `docs/STATUS.md`, target architecture
`docs/ARCHITEKTURA_DOCELOWA.md`, Mojo 1.0b API quirks `kernels/mojo/MOJO_NOTES.md`,
benchmarks `docs/BENCH_*.md` (`BENCH_NVFP4_VLLM.md`, `BENCH_QWEN35_MTP_NVFP4.md`).

Kernel toolchain: `cd tentaflow-infer/kernels/mojo && pixi run mojo build_kernels.mojo` (pixi
env is gitignored; artifacts in `build/<arch>/` ARE committed). The builder compiles the kernel
catalog in isolated Mojo units, splits a unit after a compiler offload error, stages PTX/cubins/
manifest on the same filesystem and publishes the whole arch directory with an atomic
`RENAME_EXCHANGE` - a late failure leaves the previous set untouched. PTX artifacts need
`sm_80+`.

**Direction.** A second layout (`docs/ARCHITEKTURA_DOCELOWA.md`) treats a model as a SEQUENCE OF
OPERATIONS (`forge-graph`): `forge-model` emits `Op` and knows neither HAL nor kernels, and three
executors compute the same contract - Metal, a host f32 oracle (runs without an accelerator) and
`CudaExec`. Weight form and KV paging belong to the EXECUTOR, not the model. This is the only
target path; `forge-engine` is to be rewritten onto it and disappear (order and measurement bar
in §8 of that doc). Until the measurement matches, `forge-engine` stays in production.

**Scope limits (do not overstate).** The HAL supports CUDA only. AMD/ROCm, Metal and native
Blackwell FP4 instructions are NOT implemented - a capability fallback is not backend support.
Mojo sources keep a split that allows future AMDGPU/Metal codegen, but neither backend is wired
or tested. Everything below was verified only on CUDA / RTX 4090.

### NVFP4 / FP8 path

- For a catalog checkpoint, an unset `FORGE_GEMM` auto-attempts hybrid FP8 prefill: Mojo kernels
  repack NVFP4 Q/O/gate/up/down and the single F16 `lm_head` to FP8 on GPU. `fp8mod-ffn` forces
  the attempt; any other explicit value disables auto. Source NVFP4 stays resident for decode;
  K/V are never converted.
- Conversion may only start after checking device capability, supported shapes, artifact
  completeness and free VRAM. Any unmet condition leaves the whole layer on the existing path.
- `FORGE_NVFP4_CT_LAYOUT=auto` (default) picks S0 only after those checks pass, else row-major.
  Small-batch BM16 is likewise automatic; `FORGE_NVFP4_CT_BM16=0` disables it explicitly.
- `serve`, `run`, `embed` and `ppl` always use `RowMajor36`. `TileN128K64` is an explicit
  `bench`-only comparison mode via `FORGE_BENCH_NVFP4_TILE=1` and requires
  `SpeculationKind::Off` with one active sequence.

### Speculative decoding

- `forge-engine::speculation` defines the shared `Proposer` contract, typed `DraftTree`/
  `DraftNode`, `SpeculationCoordinator`, cascade composition and per-proposer acceptance stats.
  Nodes carry source, `proposal_logprob` and `conditional_confidence`, so the same contract will
  later cover greedy and lossless stochastic acceptance.
- Working today: host `NgramProposer`, native MTP/NextN, and their priority router for the dense
  hybrid `qwen35` GGUF. Native MTP splits `nextn_predict_layers` out of the trunk and loads their
  NVFP4/Q8_0/F32 without a second copy of the target; proposer, full-draft verification and
  DeltaNet/KV checkpoints run on GPU through Mojo kernels. Server flags: `--speculative mtp`,
  `mtp:2`, `mtp:3`, `mtp+ngram:2|3` (a complete n-gram draft bypasses the MTP proposer; MTP state
  catches up on the accepted prefix). `mtp` and `mtp:3` hold K=3; K=2 is a fallback only on
  insufficient context or KV pool.
- NOT implemented: `draft-model`, `eagle`, `dflash`, `dspark` return `Unsupported`; tree
  verification, sampling beyond greedy-exact, PARD and suffix are absent.
- Native MTP is greedy-exact. Default `max_active=1`; an explicit `max_active > 1` goes through
  an atomic startup preflight. The scheduler pairs two pure-MTP requests with the same K into
  native B2 (`FORGE_NATIVE_MTP_B2` accepts only `0`/`1`, default on); different K, `mtp+ngram`,
  tiering, an incomplete pair or an unmet kernel contract fall back to serial B1. Target DeltaNet
  and draft MTP keep isolated per-sequence state under a shared lease; a restore/rollback error
  poisons and quarantines both leases.
- Admission reserves a logical future-KV-page budget per active sequence, enforces
  `max_pages_per_seq` and runs an atomic whole-batch growth preflight. A bounded queue window
  (`2 * max_active`, clamped 2–16) skips requests temporarily blocked on KV, with aging against
  starvation. Pinned borrowed-prefix pages are accounted conservatively, which can delay
  admission despite physical KV sharing.
- `forge-formats` parses `forge-speculation.json` for neural proposers (target, fingerprints,
  tensors, features, dtype/quantization, sampling, calibration, separate code/weight licenses).
  `SpeculationManifest::load` confines artifacts to the manifest directory and verifies each
  file's SHA-256; fingerprint comparison against the live target lands with the neural runtime.

### Hybrid prefill and MTP catch-up

- The hybrid target prefills in matrix chunks on GPU; dynamic DeltaNet kernels handle full
  chunks and commit recurrent state per chunk, with no sequential trip through the CPU.
- Layer-major runs full GEMM projections once per layer in a lazy arena up to P4096 and is the
  DEFAULT for compatible models (`FORGE_HYBRID_LAYER_MAJOR_PREFILL=0` disables it
  diagnostically). It sizes the arena to the current activation budget: a lone prefill uses all
  capacity, an active decode caps the scheduler quantum at T1024 and interleaves segments.
- Layer-major prefill is a TRANSACTION covering target + MTP catch-up: before mutating it
  checkpoints all DeltaNet states/windows and the partial KV tail via D2D copies into existing
  verifier buffers, and any error restores state, KV, page map, tokens and sequence lengths. The
  MTP checkpoint stays live through profile-end registration and the final GPU sync; the commit
  is validated first but applied as the last error-free change.
- Native MTP with a shared target embedding catches up the whole accepted prefix in ONE GPU
  batch; models without a compatible shared embedding keep the sequential variant.
- Hybrid models with native MTP reserve 1152 MiB of activation pool to hold prefill buffers,
  verifier buffers, DeltaNet states and batched catch-up at once.
- Kernel selection is capability-gated, and every gate has a bit-exact fallback: persistent
  DeltaNet scan only on NVIDIA / warp32 / `d_state=128` / T>128 with the artifact present
  (`chunked` forces the fallback); `FORGE_HYBRID_LAYER_MAJOR_ATTN` defaults to Mojo FA HD256
  (`exact`/`prefill` force older variants); Flash Attention HD256 defaults to the bit-exact K16
  variant, with the inexact K32 only via `FORGE_HYBRID_FA_KEY_TILE=32`;
  `FORGE_HYBRID_LAYER_MAJOR_DELTA_PREPARE=tiled` opts into tiled DeltaNet prepare. A missing
  artifact always degrades to the previous kernel rather than failing.
- Target KV keeps a compact `global_layer -> kv_layer` map and allocates slabs only for
  `Attention` layers, so a hybrid model pays KV only for its attention layers; the separate MTP
  cache keeps a single-layer identity map.
- DeltaNet D128 state uses the `ValueKey` layout, chosen once at pool creation - same byte size
  as `KeyValue`, and an incomplete artifact set or unsupported warp geometry selects the portable
  `KeyValue` before allocation.
- `FORGE_MTP_DRAFT_HEAD=nvfp4` (optional) repacks the shared Q8_0 head into a separate NVFP4 GGUF
  copy used ONLY for MTP proposals; the target verifier keeps the original Q8_0.
- Known limit: the full builder blocks FP8 paths needing PTX 8.4 while Mojo emits PTX 8.1.

### GPU histogram sampling

Active repetition / frequency / presence penalties are applied by a single histogram kernel,
followed by the existing parallel argmax or top-k selection. The default greedy path without
penalties launches no extra kernel and does no extra allocation or sync.

## Conventions

- Code comments, variable/function names, commit messages: **English**. Commit format:
  `[type]: description`.
- **NO AI / Claude attribution anywhere** - not in commits (`Co-Authored-By`), PR bodies, or code.
- Rust: rustfmt defaults, `snake_case` fns, `PascalCase` types. JS/HTML/CSS: 2-space indent,
  `camelCase` JS, `kebab-case` CSS. C#: 4-space, `PascalCase` public, `_camelCase` private.

## Code quality rules (MANDATORY - apply to every change)

Apply to humans AND every AI agent. No exceptions unless the user explicitly overrides a
specific rule for a specific task.

1. **No stubs, placeholders, or TODOs.** Every commit production-ready. Forbidden: `todo!()`,
   `unimplemented!()`, `// TODO: implement`, empty bodies returning defaults, mock responses,
   "wire this up later". A missing dependency → say so and stop; don't fake it.
2. **No backward-compat shims or fallbacks.** Change functions in place. No alias exports,
   deprecated wrappers, old-behavior feature flags, or `if let Some(old) ... else { new }` chains.
3. **No versioned function names** (`process_request_v2`, `do_thing_new`). Edit in place;
   update callers - that is the work. Git history is the version record.
4. **Check for existing functions before writing new ones.** Grep likely names/signatures/call
   sites. If one almost fits, extend it (new param / enum variant) rather than fork a parallel.
5. **Delete unused code as you go** - functions whose last caller you removed, unused imports,
   struct fields, CSS classes, i18n keys, SQL helpers. `cargo check` unused warnings are bugs.
6. **Comments describe WHY, not WHAT.** English only. File headers stay
   (`// ===== File: <name> - <purpose> =====`). Inline comments only for non-obvious intent
   (a workaround, an invariant, a perf trick). No `// CRITICAL:`, `// Fixed in this PR`,
   `// Changed from X to Y` - git blame carries history.
7. **Always use `tf-*` web components - never roll your own UI primitive.** 60+ components in
   `tentaflow-core/www/js/components/` (tf-button, tf-input, tf-select, tf-toggle, tf-checkbox,
   tf-radio, tf-textarea, tf-modal, tf-window, tf-table, tf-tabs, tf-menu, tf-searchbox,
   tf-combobox, tf-datepicker, tf-file-input, tf-toast, tf-tooltip, tf-chip, …). Use them for
   every primitive - zero raw `<button>`/`<input>`/`<select>`, hand-rolled modals, tab strips.
   Missing a feature → **extend the component**, don't fork. A pattern repeated in 2+ feature
   modules → add a new `tf-*` component. (There IS a `tf-file-input` - use it instead of raw
   `<input type="file">`.) Component styling lives in `css/controls.css` - it is the ONLY
   sheet adopted into shadow roots, so markup injected into a `tf-table` cell can never use a
   feature stylesheet's classes. `tf-table selectable="multi"` renders a checkbox in the first
   cell of every row and emits `row-select`; a plain row click stays `row-click` (open), and
   `tf-segmented` options take an `icon` attribute. Filter/action bars use the shared
   `.tf-toolbar` class (+ `.tf-toolbar-spacer` to push actions right): `tf-select`/`tf-input`
   default to `width:100%`, so a bar without it stacks every control on its own row.
8. **Plural forms go through i18n, never string concatenation.** `{count|forma1|forma2|forma3}`
   in a translation picks the right form (Polish needs all three, other languages two), so
   "1 przypadków" cannot happen. Every `project_studio` key exists in all five locales - the
   parity check is a plain key-count comparison across `www/i18n/*.json`.

9. **The em dash (U+2014) is banned - ALWAYS write a plain hyphen `-`.** Everywhere: UI texts and
   translations, seeded data, prompts, error messages, comments, docs, commit messages, mockups.

10. **Testy tylko dla rzeczy faktycznie istotnych.** Zostają wyłącznie testy, które muszą być
    sprawdzane cyklicznie: bezpieczeństwo (sandbox, autoryzacja, izolacja, walidacja wejścia),
    kontrakty binarne i formaty trwałe (protokół, codec, warianty serializowane, golden testy),
    migracje i integralność danych, krytyczne algorytmy (replikacja, sync, rozliczenia, dispatch)
    oraz regresje, które już raz realnie wystąpiły. Nie testujemy getterów, konstruktorów,
    serde dla zwykłych struktur, oczywistych mapowań, renderowania UI ani tego, co gwarantuje
    kompilator. Podczas developowania można pisać testy pomocnicze bez ograniczeń, ale **przed
    zamknięciem zadania wszystko zbędne trzeba usunąć** (razem z fixture'ami i helperami, które
    stały się nieużywane). Jeden reprezentatywny przypadek zamiast wielu wariantów tego samego.
    Test, który nie złapałby realnego błędu, jest kosztem, nie zabezpieczeniem.

## gstack & skill routing

For web browsing use the `/browse` skill - never `mcp__claude-in-chrome__*`. Other gstack
skills (if installed): `/qa`, `/qa-only`, `/review`, `/ship`, `/investigate`, `/design-review`,
`/land-and-deploy`, `/canary`, `/benchmark`, `/codex`, `/cso`, `/careful`, `/freeze`, `/guard`.

When a request matches a skill, invoke it FIRST: bugs/errors → investigate; ship/deploy/PR →
ship; QA → qa; code review → review; architecture review → plan-eng-review; design polish →
design-review.
