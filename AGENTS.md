# AGENTS.md

This file provides guidance to Codex (Codex.ai/code) when working with code in this repository.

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

`python3 scripts/check-cargo-workspace.py` egzekwuje te zasady dla wszystkich
własnych pakietów, w tym addonów z `tentaflow-core/addons/`. Jedyny wyjątek to
`tentaflow-core/addon-sdk/template/`, szablon kopiowany przez autorów spoza
repozytorium: buduje się sam, bez workspace. Szczegóły retencji,
opcjonalnego sccache i audytu:
[docs/build-performance.md](docs/build-performance.md) oraz
[docs/cargo-dependencies-audit.md](docs/cargo-dependencies-audit.md).

Outlook, SharePoint RAG i Teams znajdują się w `tentaflow-core/addons/`
i są jawnymi członkami workspace. Usunięto addon WASM `teams-bot`; natywny
Meeting Bot w `tentaflow-containers/agents/native/teams-bot/` pozostaje
osobnym, aktywnym pakietem `tentaflow-teams-bot`.

Feature flags on `tentaflow-core`:

| Flag | Purpose |
|------|---------|
| `docker` | Docker management (bollard) |
| `inference-llamacpp` | llama.cpp backend |
| `inference-mlx` | Apple MLX (macOS only) |

The main binary enables `docker` by default. macOS additionally enables `inference-mlx`.

## Tests

```bash
# All tests (from tentaflow-core/)
cd tentaflow-core && cargo test --lib --tests

# Specific module
cargo test --lib mesh::security

# Single test
cargo test --lib mesh::security::tests::pair_two_nodes_full_flow

# Skip MLX example (fails without feature flag)
cargo test --lib    # not cargo test (which includes examples)
```

## Architecture

### Crate Dependency Graph

```
tentaflow (binary: API gateway + mesh node)
  └── tentaflow-core (shared library)
        └── tentaflow-protocol (QUIC protocol types, CBOR zero-copy)

tentaflow-desktop/{linux,macos,windows} (native desktop apps)
  ├── tentaflow-desktop/core (shared desktop logic)
  │     ├── tentaflow-core
  │     └── tentaflow-ui (egui/wgpu GUI)
  └── tentaflow-ui

tentaflow-mobile (Android JNI + iOS Swift bridge)
  ├── tentaflow-core
  └── tentaflow-ui

tentaflow-client/native (Rust FFI → .NET P/Invoke)
  └── tentaflow-protocol

tentaflow-client/dotnet (C# wrapper over native)

tentaflow-models (training pipeline for Qwen 3.5-0.8B orchestrator)

mlx-models (Apple MLX inference bindings)
```

### Core Modules (tentaflow-core/src/)

- **mesh/** - P2P networking: mDNS discovery, QUIC transport, CRDT state sync, gossip (SWIM), node pairing (PIN + Ed25519/X25519/ChaCha20-Poly1305), key rotation epochs, trust revocation broadcast
- **addon/** - WASM plugins: Wasmtime (desktop) / wasmi (mobile), permission system, event bus, host functions, instance pooling, rate limiting
- **routing/** - Request routing: load balancer with circuit breaker, chat/embeddings/TTS/STT handlers, local inference, mesh forwarding
- **services/manifest/** - Service Manifest registry: ładowanie wygenerowanego rejestru z `services_generated.rs`, walidacja semantyczna (4 reguły), katalog silników udostępniany przez `/api/services/manifest`. Patrz sekcja `## Service Manifest`.
- **license/** - Sprawdzanie tieru licencji (Free/Pro/Enterprise), gating opcji `download` w manifestach
- **api/** - HTTP: OpenAI-compatible `/v1/*`, Dashboard `/api/*` (JWT), WebSocket metrics
- **flow_engine/** - DAG-based workflow execution with typed adapters
- **inference/** - LLM backends: llama.cpp, MLX, model manager
- **net/quic/** - QUIC client/server with TLS 1.3
- **db/** - SQLite (rusqlite, bundled), migrations, repository pattern

### Key Design Patterns

**Protocol serialization**: All QUIC messages use CBOR (zero-copy binary), not JSON. Protocol types live in `tentaflow-protocol/src/`. Two ALPN protocols: `tentaflow` (client→node) and `tentaflow-mesh` (node↔node).

**build.rs wykonuje dwa zadania**: (1) kompiluje addony WASM z `tentaflow-core/addons/` do `wasm32-wasip1` i osadza je przez `include_bytes!`, (2) osadza pliki statyczne `www/` z rozpoznawaniem MIME. Zmiany w `www/` wymagają ponownej kompilacji.
Bundled addon updates at startup are driven by `bundle_hash` (computed from embedded addon payload), not only by manifest `version`, so manifest-only changes propagate to the installed DB state without a forced version bump.

**Mesh security layers**: TLS 1.3 (transport) → Ed25519 identity → X25519 DH key exchange → ChaCha20-Poly1305 AEAD with epoch-based key rotation (24h interval, 7-day grace period) and replay protection (sequential nonce + sliding window).

**Pairing / First Contact**:
- Pierwszy kontakt nie idzie już przez istniejący `mesh` stream, tylko przez osobny ALPN `tentaflow-pairing/v<SCHEMA_VERSION>`.
- `MeshPairingStartRequest` może nieść hinty transportowe (`remote_addresses`, `remote_relay_url`, `remote_hostname`) z QR albo z autodiscovery.
- QR payload `tentaflow-pair://...` powinien zawierać co najmniej `node_id`, `pin`, oraz gdy są znane także `addr=` i `relay=`.
- Po potwierdzonym parowaniu utrwalamy `trusted_contact:*` w `settings`, żeby reconnect po zmianie sieci mógł iść od razu przez relay/direct hints zamiast czekać na świeże discovery.
- `MeshNodeInfo.connection` raportuje do GUI aktywną ścieżkę iroh (`p2p`/`relay`, `lan`/`wan`, adres, lista pathów), więc ekran Mesh pokazuje realny transport zamiast zgadywać po statusie.
- Receiver zapisuje `pending_contact:*` w settings, żeby późniejsze `confirm/reject` mogły dociągnąć połączenie do inicjatora nawet bez świeżego autodiscovery.
- `mesh` stream jest dalej używany po zestawieniu łączności do `PairingConfirm/Reject`, `NodeInfo` i `TrustedKeysSync`.

**Mesh connection lifecycle (iroh)**:
- Transport iroh QUIC obsługuje `IrohMeshManager` (`tentaflow-core/src/mesh/iroh_manager.rs`). `net/iroh/relay.rs::load_relay_url` bierze wartość zapisaną w konsoli (DB `mesh.iroh_relay_url`), a gdy jej nie ma - `[mesh] iroh_relay_url` z pliku konfiguracji. Pusta wartość oznacza brak relay, brakujący klucz w pliku - domyślny `https://relay.nextapp.pl`. `net/iroh/endpoint.rs` ustawia `RelayMode::Custom` dla otrzymanego URL; `None` wyłącza relay (`RelayMode::Disabled`), a razem z nim DHT i mapowanie portów. Nie korzysta wtedy z presetu N0.
- `[mesh] static_peers` (`host:port`) mówi, gdzie szukać sparowanych węzłów, gdy mDNS, DHT i relay są niedostępne (`mesh/static_peers.rs`). Granicą zaufania pozostaje parowanie: pod adresem najpierw sprawdzana jest tożsamość, a połączenie powstaje tylko ze sparowanym węzłem.
- Discovery and auto-connect are intentionally separate concerns now: `PeerDiscovered` always feeds GUI/peer_store, but automatic mesh dialing is only for trusted peers. Discovery/known-peers/topology merge fresh addresses into `trusted_contact:*`, keep the currently working direct path first, and reconnect via hints instead of dialing every newly seen interface.
- Lista `MeshNodeList` pokazuje lokalny węzeł, peery wykryte przez lokalny mDNS oraz aktywnie zaufane według lokalnego `MeshSecurity`. Znacznik `is_lan_discovered` jest efemeryczny i nie pochodzi z gossip, odtworzonych kontaktów ani samego połączenia przychodzącego. Filtr obejmuje zarówno rejestr, jak i `peer_store`; zaufany peer może pozostać widoczny offline lub korzystać z relay. Relay i DHT służą transportowi oraz odnajdywaniu znanych identyfikatorów, nie enumeracji obcych urządzeń na liście.
- Zaufanie przekazane przez `TrustedKeysSync` nadal daje widoczność: po sparowaniu A–B oraz A–C synchronizacja kluczy pozwala B i C ufać sobie bez dodatkowego parowania. Filtr nie wymaga `approved_by` równego lokalnemu ID; odrzuca kontakty bez aktywnego zaufania, a nie zaufanie propagowane w mesh.
- On simultaneous dial (A→B and B→A concurrently) iroh produces two distinct QUIC connections. `register_connection` applies a deterministic tie-break: **outgoing wins only if `self_hex < peer_hex`** (lexicographic on endpoint-id hex). Both sides converge on the same physical connection; the loser is closed with reason `"tie-break-loser"`.
- `dial_locks: HashMap<peer_hex, Arc<Mutex<()>>>` - per-peer async mutex. All three `connect_to_peer*` variants acquire the lock before `endpoint.connect`, so at most one dial per peer is in flight. Lock is dropped on `disconnect_peer`.
- Heartbeat: sole producer is the loop in `pipeline.rs` (broadcasts CBOR `HeartbeatMetrics` every `heartbeat_interval_ms`, default 500). The empty `run_heartbeat_loop` stub in `iroh_manager.rs` has been removed.
- Upgrade path: `sanitize_trusted_contacts` runs at startup and strips `settings.trusted_contact:*` entries still pointing at the dead `use.iroh.network` default.

**Dashboard**:
- Frontend `www/` uses vanilla JS + custom elements `tf-*` from `tentaflow-core/www/js/components/`.
- The Addons (WASM) view uses `tf-chip`, `tf-searchbox`, `tf-toggle`, and `tf-button`; layout and styling live in `tentaflow-core/www/css/addons.css`.

**Odczyt strony przez model** (`execute_documents`, bloki `document_parse`, `vision_parse`, `vision_parse_pages`):
- Strona jest wynikiem tylko wtedy, gdy model sam skończył: `finish_reason == "stop"` i obecna treść (pusty tekst to pusta strona). Limit tokenów, filtr treści, brak odpowiedzi lub brak powodu zakończenia to błąd, po którym alias próbuje kolejnego modelu. Regułę trzyma `services/document/mod.rs::whole_page`.
- Sprawdzenie stoi w `services/runtime/protection/reply.rs::Access::chat`, przed zamknięciem próby w ewidencji C2. Nie przenoś go do wywołującego: ucięta strona byłaby już zapisana jako zakończona.
- Nowy czytnik stron ustawia `ctx.task_kind = READING` i idzie przez `execute_chat`. Bez tego strona jest traktowana jak zwykły czat, w którym ucięta odpowiedź pozostaje poprawna.
- Cel typu Flow zawsze kończy się „stop”, dlatego `send_chat` sprawdza dla niego `meta["llm_truncated"]`.
- Serwer modelu z tego repo musi podawać prawdziwy `finish_reason`, nigdy stałe „stop”. Sam ostatni token nie jest dowodem: `nemotron-parse` ma `forced_eos_token_id`, więc transformers wpisują token końca na limicie. Jego serwer ocenia długość odpowiedzi, przerwane powtórzenia i niedomknięte obiekty. Kontrakt `/v1/infer` (`paddle-ocr`, `nemotron-ocr`) nie ma powodu zakończenia i ta reguła go nie obejmuje.
- Cel `rag-parse` to model czatu, który przyjmuje obraz, albo parser `paddle-ocr-mlx` na macOS. Pozostałe silniki bez powierzchni `chat` (`apple-ocr`, `onnx-ocr`, `paddle-ocr`) nie obsługują tej ścieżki.
- `paddle-ocr-mlx` (`vision::DocumentParser`) działa w procesie Core i nie ogłasza powierzchni `chat`. Resolver dopuszcza go po silniku z wiersza usługi, nigdy po nazwie z żądania, tylko przy `task_kind == READING` i tylko na węźle, który dostał stronę. Stronę podaje mu wyłącznie `executor.rs::read_page`, po `protection::prepare`. Nie dodawaj drugiego wejścia, bo ominęłoby uprawnienia, ewidencję i tryb ochrony.
- Most MLX trzyma jeden model i czyta jedną stronę naraz. Strona czekająca na model, który zatrzymano lub podmieniono, kończy się błędem, bo ewidencja wskazuje już starą wersję.

### Mesh Protocol Discriminants

| Byte | Message | Status |
|------|---------|--------|
| 0x01-0x03 | ModelRequest, IngestRequest, CancelRequest | Client→Node |
| 0x10-0x18 | Heartbeat, CRDT, FullState, Forward, Models, Containers, Services, NodeInfo | Node↔Node |
| 0x20-0x22 | PairingRequest/Confirm/Reject | Pairing flow |
| 0x23 | TrustRevoked | Revocation broadcast |
| 0x24 | TrustedKeysSync | Post-pairing key sync |
| 0x25 | KeyRotation | Epoch key rotation |
| 0x30-0x33 | MeshCommand/Response/DeployProgress/LogChunk | Management (trusted only) |

## Service Manifest

Single source of truth dla wszystkich silników AI (LLM, TTS, STT, embeddings, vision, image-gen itd.). Każdy silnik = jeden plik TOML w `tentaflow-containers/<category>/_services/<engine_id>.toml`. Build.rs `tentaflow-core` waliduje manifesty przy `cargo build` i generuje:

- Rust const w `$OUT_DIR/services_generated.rs` - statyczny rejestr używany przez `tentaflow-core/src/services/manifest/registry.rs`
- JS module `tentaflow-core/www/js/generated/services-manifest.js` - importowany dynamicznie przez `www/js/modules/catalog/manifest-store.js` w GUI

## Legacy Cleanup
- `tentaflow-core/wwwroot/` zostało usunięte; jedynym aktywnym dashboardem jest `tentaflow-core/www/`.
- Binary protocol nie wspiera już legacy `NodeListRequest` ani `NodeInfoRequest`; GUI i backend używają ścieżki `MeshNode*`.
- Self-hosted iroh relay deployment assets live in `tentaflow-containers/tools/docker/iroh-relay/`; the old top-level `deploy/iroh-relay/` location is no longer used.
- `deploy.docker` supports both single-container deployments via `context_path` and multi-container stack deployments via `compose_path`.
- Manifests may set `engine.resource_kind` to `ai` or `infra`; the catalog renders infrastructure separately so supporting stacks do not appear as AI runtimes.

Pełna specyfikacja: `tentaflow-containers/_schema/SCHEMA.md`. Schema JSON: `tentaflow-containers/_schema/schema.json`.

### Struktura katalogu

Kategorie z ≥1 plikiem `*.toml` w `_services/` pokazują się w GUI; puste są ukryte.

| Katalog | Kategoria | Przykładowe silniki |
|---------|-----------|---------------------|
| `tentaflow-containers/llm/_services/` | Large Language Models | llama-cpp, mlx, vllm, sglang, ollama, tensorrt-llm |
| `tentaflow-containers/stt/_services/` | Speech-to-Text | whisper, parakeet, qwen-asr |
| `tentaflow-containers/tts/_services/` | Text-to-Speech | sherpa-onnx, xtts, voxcpm |
| `tentaflow-containers/image-gen/_services/` | Generowanie obrazów | comfyui, stable-diffusion-cpp |
| `tentaflow-containers/agents/_services/` | Autonomiczne agenty | teams-bot |

Pozostałe katalogi (`vision`, `video-gen`, `music-gen`, `model-3d-gen`, `tools`) istnieją w drzewie, ale dopóki nie dodasz pliku TOML do ich `_services/`, GUI nie pokaże tej sekcji.

### Anatomia pliku TOML

```toml
[engine]
id = "vllm"
category = "llm"
name = "vLLM"
description_pl = "..."
description_en = "..."
homepage = "https://github.com/vllm-project/vllm"
license = "Apache-2.0"
icon = "vllm"
default_port = 8000
api = "openai-compatible"
version = "0.6.3"

[deploy.docker]
context_path = "llm/docker/vllm"
platforms = ["linux", "windows"]

[deploy.native]
platforms = ["linux", "windows"]
runtime = "python-bundle"
bundle_path = "llm/python/vllm"

# Opcjonalnie:
# [deploy.external]
# platforms = ["linux", "macos", "windows"]
# detection_binary = "ollama"
# detection_endpoint = "http://localhost:11434"
# detection_health_path = "/api/tags"

[[model_preset]]
id = "qwen3-5-0-8b"
display_name = "Qwen 3.5 0.8B"
repo = "Qwen/Qwen3.5-0.8B"
recommended = true
```

Pełny opis pól w `tentaflow-containers/_schema/SCHEMA.md`.

### Tryby deploymentu

Manifest ma do trzech sekcji deploy (każda renderuje przycisk w wizardzie):

- **`[deploy.docker]`** - obraz Docker budowany lokalnie z `context_path`. Opcjonalny `download_image` (Pro feature, prebuilt OCI).
- **`[deploy.native]`** - natywne uruchomienie. Pole `runtime` decyduje:
  - `embedded` - wkompilowane w binarkę `tentaflow`. Gating opcjonalnie przez Cargo `feature_flag` (np. llama.cpp, MLX) albo przez `target_os` / stałą zależność (np. `apple-tts`, vision/* przez `tract-onnx`) - wtedy `feature_flag` pomijamy.
  - `binary` - natywna binarka budowana skryptem `binary_path/build.sh` (np. sherpa-onnx, stable-diffusion-cpp).
  - `python-bundle` - bundle Pythona w `bundle_path` (np. vllm, xtts, comfyui).
- **`[deploy.external]`** - wykrycie zewnętrznego daemona w `PATH` z health-checkiem (np. ollama).

### Native Python Bundles

- Native `python-bundle` używa wspólnego katalogu modeli w `models/`; runner ustawia `HF_HOME`, `HUGGINGFACE_HUB_CACHE`, `TRANSFORMERS_CACHE` i `TORCH_HOME` tak, żeby Docker i native widziały te same pliki modeli.
- Cache runtime bundli można przenieść przez `TENTAFLOW_CACHE_DIR`, co jest przydatne na hostach gdzie `/tmp` jest `tmpfs` albo mało miejsca.
- Runner tworzy wersjonowane template w `<cache>/bundle-templates/<engine>/<template_hash>/venv` i osobne instancje w `<cache>/bundle-instances/<engine>/<instance_name>/`.
- Przy tworzeniu instancji runner próbuje najpierw zrobić hardlink plików z template; zwykła kopia jest tylko fallbackiem. To ogranicza zużycie miejsca dla ciężkich env typu `vllm`.
- Bundla z wrapperem HTTP (`parakeet`, `qwen-asr`, `xtts`, `voxcpm`) muszą trzymać własne `requirements.lock` obok `bundle.toml`, bo upstream repo nie gwarantują `fastapi`/`uvicorn` ani zależności wrappera.
- Native deploy wstrzykuje `PORT` z wizarda/compose do procesu Pythona; `bundle.toml` powinien używać `${PORT:-<domyślny_port>}` zamiast sztywnej wartości.
- `ServiceManifestDeployRequest` dla `runtime=embedded` nie może kończyć się samym rekordem `deployment`: po udanym deployu musi też utworzyć/odświeżyć wpis w tabeli `services`, żeby backend przywracał taki serwis po restarcie i żeby ekran `Services` nie był pusty po natywnym deployu `llama.cpp` / `mlx` / `whisper`.

### Walidacja

Build.rs sprawdza 4 reguły semantyczne przy każdym `cargo build`:

1. `engine.id` pasuje do regex `^[a-z0-9][a-z0-9_-]{0,63}$` (chroni przed path-traversal).
2. Manifest ma przynajmniej jedną sekcję deploy (`docker`, `native` lub `external`).
3. `deploy.native.runtime` spójny z polami: `embedded` MOŻE mieć `feature_flag` (gdy gating przez Cargo feature) ale nie musi (gdy gating przez `target_os` lub stałą zależność, np. `apple-tts`, vision/* przez `tract-onnx`); `embedded` NIE MOŻE mieć `binary_path` ani `bundle_path`. `binary` ⇒ `binary_path`. `python-bundle` ⇒ `bundle_path`. Tylko jedno z trzech.
4. Ścieżki `context_path` / `binary_path` / `bundle_path` istnieją na dysku.

Globalna unikalność `engine.id` jest egzekwowana cross-file.

### API endpoints

| Endpoint | Opis |
|----------|------|
| `GET /api/services/manifest` | Cały manifest jako JSON (lista silników) |
| `GET /api/services/manifest/:engine_id` | Pojedynczy silnik |
| `GET /api/license/info` | Tier licencji (`{tier, allows_pro, allows_enterprise}`) |
| `POST /api/services/deploy` | Deploy silnika (body: `engine_id`, `deploy_method` ∈ `docker`/`native`/`external`, `node_id`, `config`) |
| `GET /api/services/deployed` | Lista uruchomionych deploymentów |

Implementacja: `tentaflow-core/src/api/dashboard/api_services_manifest.rs`.

### Jak dodać nowy silnik

1. Wybierz kategorię (`llm`, `tts`, `stt`, ...) i utwórz `tentaflow-containers/<category>/_services/<engine-id>.toml` zgodnie z `_schema/SCHEMA.md`
2. Dla `[deploy.docker]`: dodaj `<category>/docker/<engine-id>/{Dockerfile, entrypoint.sh, ...}`
3. Dla `[deploy.native]` runtime=`binary`: dodaj `<category>/native/<engine-id>/build.sh`
4. Dla `[deploy.native]` runtime=`python-bundle`: dodaj `<category>/python/<engine-id>/{bundle.toml, server.py}`
5. Dla `[deploy.native]` runtime=`embedded`: tylko TOML manifest + Cargo feature w `tentaflow-core/Cargo.toml`
6. `cargo build` w `tentaflow-core/` - walidacja + auto-generacja Rust + JS rejestru
7. Reload GUI - kafelek silnika pojawi się dynamicznie z manifestu

## Profilowanie Nsight Systems

Profilowanie CPU + GPU (NVIDIA Nsight Systems) per-card / per-node sterowane z GUI. Sesja jest uruchamiana lokalnie albo na zaufanym nodzie mesh przez forwarding CBOR; raport jest renderowany w przeglądarce bez zewnętrznego viewera.

### Architektura

- **`tentaflow-core/src/profiling/`** - runner `nsys`, parser SQLite eksportu, builder timeline, storage (FIFO 20 sesji), capability detection (`nsys --version`, cache 5s).
- **`tentaflow-protocol/src/profiling.rs`** - typy CBOR: `NsightScope`, `ProfileReport`, oraz `NsightPayload` z 5+1 parami request/response.
- **`tentaflow-core/src/dispatch/mesh_write_handlers.rs`** - 6 handlerów (`start`, `stop`, `sessions`, `report`, `delete`, `download`), `policy=Admin`.
- **`tentaflow-core/src/dispatch/command_executor.rs`** - wykonanie zdalne; forwarding przez `MeshCommandType::Nsight*` (typed payloady CBOR, tylko trusted peer).
- **`tentaflow-core/src/mesh/peer_store.rs`** - propagacja capability `nsys_available` + `nsys_version` przez `HeartbeatMetrics`.
- **GUI**: `tentaflow-core/www/js/modules/mesh-detail-nsight.js` (modal startu, badge REC z countdown, lista sesji), `tentaflow-core/www/js/modules/profile-report.js` (6 KPI tiles, 7 zakładek `tf-tabs`: Overview / GPU Kernels / CUDA APIs / Memory / CPU Samples / NVTX / Timeline; vanilla SVG line chart per karta dla SM / Memory / Power). Routing: `Router.navigate('profile-report', { nodeId, sessionId })`. Per-card przycisk "Profile" widoczny gdy `gpu.vendor === 'Nvidia'` ORAZ `node.nsys_available`.

### Tryby profilowania

| `NsightScope` | Flagi `nsys profile` |
|---------------|----------------------|
| `Cpu` | `--sample=cpu --trace=osrt --gpu-metrics-device=none` |
| `GpuIndex(i)` | `--sample=none --trace=cuda,cudnn,cublas,nvtx --gpu-metrics-device=<i>` |
| `GpuAll` | `--sample=none --trace=cuda,cudnn,cublas,nvtx --gpu-metrics-device=all` |
| `BothIndex(i)` | `--sample=cpu --trace=cuda,cudnn,cublas,osrt,nvtx --gpu-metrics-device=<i>` |
| `BothAll` | `--sample=cpu --trace=cuda,cudnn,cublas,osrt,nvtx --gpu-metrics-device=all` |

### Wymagania

- `nsys` w `PATH` (CUDA Toolkit z Nsight Systems). Detekcja przez `nsys --version`, capability cache 5s.
- DGX Spark / arm64-sbsa: brak specjalnych ścieżek - wystarczy zainstalowany Nsight Systems dla arm64.
- Sesja działa lokalnie na nodzie posiadającym GPU; mesh forwarding jest tylko transportem żądań.

### Limity

- 1 aktywna sesja per nod (kolejne `start` odrzucane).
- `duration_seconds` ∈ `0..=600` (`0` = manual stop przez `nsight.stop`).
- `label` ≤ 128 znaków, bez znaków kontrolnych.
- Storage FIFO: maks 20 sesji per nod; rotacja sierot starszych niż 1h bez `summary.bin`.

### Storage layout

```
<TENTAFLOW_HOME>/nsight/<node_id>/<session_id>/
├── report.nsys-rep    # surowy raport nsys
└── summary.bin        # CBOR ProfileReport (parsed timeline + KPI)
```

`session_id` walidowane regex `^[a-f0-9]{16,32}$`. Przed `nsys export` runner robi `tokio::fs::symlink_metadata` na ścieżce wyjściowej (anty path-traversal).

### Bezpieczeństwo

- Shell injection: każdy argument `nsys` jest oddzielnym `String`, zero `format!()` shell concat.
- Resource exhaustion: limity (1 sesja/nod, FIFO 20, duration ≤ 600s, label ≤ 128).
- Permission: handlery `policy=Admin`; mesh route akceptuje wyłącznie trusted peerów.

### Audit events

`repository::log_audit` zapisuje:

- `nsight.start` - przy starcie sesji (lokalnej lub zdalnej).
- `nsight.stop` - przy ręcznym lub automatycznym (timeout) zakończeniu.

## Chat pipeline po cleanup

Router chat obsługuje dokładnie dwie ścieżki:

1. **Flow-engine driven** - jeśli request model ma przypisany flow w `flow_model_bindings`
   (albo jest domyślny flow dla `service_type="chat"`), request idzie przez `FlowDispatcher`
   → `execute_flow` (blocking) albo `execute_streaming_flow` (dla SSE). Adaptery wykonują
   pipeline krok po kroku. Streaming: tylko `llm` adapter eksponuje port `stream` (QUIC
   `send_request_stream` lub HTTP `chat_completion_stream`); pozostałe node types pracują
   w full/blocking mode.

2. **Bare passthrough** - jeśli żaden flow nie pasuje, chat.rs/streaming.rs wywołuje
   bezpośrednio backend LLM (QUIC/HTTP/local inference) bez żadnego pre/post-processingu
   request'a.

Usunięte moduły (były częścią starego "jarvis" pipeline'u):
- `routing/memory_integration.rs` - wstrzykiwanie memory context, conversation cache,
  voice-based personalization. Funkcjonalność można odtworzyć przez user-defined flow
  z node'ami `conversation_history` + `memory` + `speaker_context`.
- `memory_analyzer/` - LLM-based decision "czy odpytać memory engine". Obecnie: flow
  user-defined albo brak.
- `intent_analyzer/` - LLM-based klasyfikacja intencji + speaker enrollment trigger.
  Obecnie: flow user-defined albo enrollment manualny przez dashboard.
- 19 hardcoded prompt stałych + 3 pliki `.txt` → biblioteka promptów z historią wersji
  (`prompts/`, ekran „Prompty”) i/lub seed pod konkretne use-case (obecnie jeden:
  `transcription_summarization` w 5 językach).

### Zarejestrowane node types i porty

FlowDispatcher (`tentaflow-core/src/flow_engine/dispatcher.rs`) rejestruje adaptery dla
wszystkich node types używanych w seedowanych flows. Walidacja flow_json przy save
(`validate_flow_json_str` w `dispatch/handlers.rs`) odrzuca flows odwołujące się do
niezarejestrowanych typów lub nieistniejących portów - więc każdy typ obecny w seed
musi mieć adapter.

| Node type | Adapter | supported_output_ports | Źródło |
|-----------|---------|------------------------|--------|
| `trigger` | `TriggerNodeAdapter` | `["full"]` | `adapters/trigger.rs` |
| `output` | `OutputNodeAdapter` | `["full"]` | `adapters/output.rs` |
| `condition` | `ConditionNodeAdapter` | `["full"]` | `adapters/condition.rs` |
| `pii_filter` | `PiiFilterNodeAdapter` | `["full"]` | `adapters/pii_filter.rs` (reguły z `pii_rules`) |
| `tts_clean` | `TtsCleanNodeAdapter` | `["full"]` | `adapters/tts_clean.rs` (reguły z `tts_cleaning_rules`) |
| `llm` | `LlmNodeAdapter` | `["stream", "full"]` | `adapters/llm.rs` - real streaming |
| `rag`, `stt`, `tts`, `embeddings`, `memory`, `conversation_history`, `session_context`, `speaker_context` | odpowiednie `*NodeAdapter` | `["full"]` | `adapters/*.rs` |

Logika `trigger`/`output`/`condition`/`pii_filter`/`tts_clean` żyje w modułach adapterów
jako `pub fn build_*` / `apply_*` - executor_async woła je dla szybkiej ścieżki
wewnętrznej; adaptery wywołują te same funkcje. Zero duplikacji.

`FlowEdge.from_port` i `to_port` (default `"full"` / `"in"`) określają który port
node'a jest podpięty. Walidacja sprawdza że `from_port` ∈ `supported_output_ports` i
`to_port` ∈ `supported_input_ports` po obu stronach edge'a.

Seedowane flows (`db/seed.rs`): `Standardowy pipeline LLM`, `Standardowy pipeline TTS`,
`teams-flow`. Test `seeded_flows_pass_adapter_validation` egzekwuje że każdy z nich
parsuje i przechodzi walidację przy świeżej bazie.

Test reference: `cargo test --lib seeded_flows_pass_adapter_validation`.

## Configuration

`config.toml` at project root. Key sections: `[server]`, `[protocols.quic]`, `[mesh]`, `[load_balancing]`, `[monitoring]`. Default HTTPS/QUIC port: 8090.

## Conventions

- Comments in code: English only
- Variable/function names: English
- Commit messages: English, format `[type]: description`
- Rust: `rustfmt` defaults, `snake_case` functions, `PascalCase` types
- JS/HTML/CSS: 2-space indent, `camelCase` JS, `kebab-case` CSS
- C#: 4-space indent, `PascalCase` public, `_camelCase` private fields

## Code quality rules (MANDATORY - apply to every change)

These rules apply to humans AND to every AI agent working on this repo. No exceptions unless the user explicitly overrides a specific rule for a specific task.

### 1. No stubs, placeholders, or TODOs
- Every commit must be production-ready. If you cannot finish a feature in this pass, do not ship a partial implementation that pretends to work.
- Forbidden: `todo!()`, `unimplemented!()`, `// TODO: implement`, empty function bodies that return defaults, mock responses, "we'll wire this up later" scaffolding.
- If a dependency is missing, say so and stop. Do not fake it.

### 2. No backward-compatibility shims, no fallbacks
- When you change a function, change it in place. Do not keep the old version around "just in case".
- No alias exports, no deprecated wrappers, no feature flags for old behavior, no `if let Some(old) = ... else { new_path }` fallback chains.
- Exception: only when the user explicitly asks for compat (rare - assume never).

### 3. No versioned function names
- Forbidden: `process_request_v2`, `do_thing_new`, `calculate_ultrafast`, `handle_event_improved`, `user_check_permission_fixed`.
- If you are improving an existing function, **edit it in place**. The git history is the version record; the code should have one name per concept.
- If the signature change breaks callers, update the callers. That is the work.

### 4. Check for existing functions before writing new ones
- Before adding a new function, search the crate (or the relevant module) for something that already does this. Use Grep/ripgrep on likely names, likely signatures, and likely call sites.
- If a similar function exists and almost fits, extend it (new parameter, new enum variant) rather than forking a parallel one.
- This applies to Rust, JS, CSS, DB helpers - everywhere.

### 5. Delete unused code as you go
- When a refactor removes the last caller of a function, delete the function in the same commit. Do not leave dead code "in case we need it".
- Same for unused imports, unused struct fields, unused CSS classes, unused i18n keys, unused SQL helpers.
- `cargo check` warnings about unused items are bugs, not noise.

### 6. Comments describe WHY, not WHAT
- English only.
- File headers stay: `// ============ File: <name> - <1-sentence purpose> ============`.
- Inline comments only when the code's intent is not obvious from names - e.g. a workaround for a known bug, a non-obvious invariant, a performance trick. Do not narrate what the next line does.
- Forbidden: meta-comments like `// CRITICAL:`, `// OPT-001`, `// Fixed in this PR`, `// Changed from X to Y`, `// OWASP-xxx`. Git blame carries history; comments carry intent.

### 7. No cosmetic edits outside the task
- Do not reorder imports, rewrap lines, fix unrelated whitespace, or rename unrelated symbols while making a feature change. Those belong in a separate formatting commit if at all.

### 8. One look for everything - never roll your own UI primitive

**New things** (a screen, a window, a settings page, an addon view) follow `mockups_unified/README.md`:

- Every visible part is a control of `tentaflow-view` (Rust; drawn as HTML, CSS and animation by `tentaflow-view-web`). A screen only arranges controls: no buttons, fields, windows, tables, calendars or stylesheets of its own.
- **A picture first.** Any change a person can see starts as a mockup made of the real controls, with its phone width, empty, loading and error states. The code of the screen is written only after the owner clearly said yes to that picture.
- Something is missing in a control: extend the control and its page in the catalogue (`mockups_unified/rust.html`), never a one-off on a screen.
- **The same thing is always done the same way.** What opens (details beside the list, a window, a wizard, a page of its own), where it is saved and how news is told is decided by the tables in the part `Co kiedy` of that file. A case that is not there gets a rule there first, never an exception on a screen.
- Values come from `tentaflow-view/style/tokens.css`, never as literals. Everything that appears, leaves, folds or moves is animated, and nothing flickers while data load.
- Data come through one `Source`; permissions are always the one matrix (`FieldKind::Right`); a new thing is made in steps with the one `wizard`.
- It works with a mouse, a keyboard and a finger, and nothing sticks out at 390 px.

**Present screens** in JavaScript keep working as they are and are replaced one by one, each after its own yes. Do not restyle them on the way. When one of them needs a fix, the rules below hold.

Project components live under `tentaflow-core/www/js/components/` - currently: `tf-button`, `tf-chip`, `tf-input`, `tf-menu`, `tf-searchbox`, `tf-select`, `tf-table`, `tf-tabs`, `tf-toggle`, `tf-window`.

**Rules:**
- For every UI primitive (button, input, select, toggle, chip, tabs, window/modal, searchbox, menu, table) use the `tf-*` component. Zero `<button>`, `<input>`, `<select>`, hand-rolled `.tabs-bar`, hand-rolled modal overlays in feature modules. The only permitted raw `<input>` is `type="file"` (no tf-file-input exists yet).
- If a `tf-*` component is missing a feature you need (animation, slot, event, variant, prop) - **extend the component**, don't build a one-off. Add the prop to the component's API, update its CSS, bump the demo if one exists.
- If a pattern is repeated in feature code (e.g. an oauth-mode radio card pattern, or a permission matrix cell), consider adding a new `tf-*` component. Add it when the pattern appears in 2+ places OR the feature module exceeds ~30 lines of markup for the same element.
- If a component's existing behavior is broken (no animation, wrong focus ring, missing keyboard handler), fix the component rather than working around it in the feature module.
- Code review rejects any diff that renders a custom tab strip, custom toggle, custom select dropdown, custom modal, etc., when a `tf-*` component exists. "Slight visual difference" is not justification - change the component's CSS variant.

**Why:** one-off UI primitives drift in look, accessibility, animation timing, and keyboard behavior. Users notice inconsistency. Components centralize the fixes.

### Enforcement
- Code review (human or `code-reviewer` agent) rejects any diff violating these rules.
- If an agent reports "I added a stub because X" or "I kept the old function for compat" - that is a reject condition; the work goes back for a real implementation.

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

## gstack

For all web browsing, use the `/browse` skill from gstack. Never use `mcp__claude-in-chrome__*` tools.

Available gstack skills:

| Skill | Purpose |
|-------|---------|
| `/browse` | Headless browser for web browsing, QA testing, screenshots |
| `/connect-chrome` | Launch real Chrome controlled by gstack with Side Panel |
| `/qa` | Systematic QA testing + fix bugs found |
| `/qa-only` | QA testing report only (no fixes) |
| `/design-review` | Visual QA: find and fix spacing, hierarchy, AI slop issues |
| `/design-consultation` | Product design system creation |
| `/design-shotgun` | Generate multiple design variants for comparison |
| `/review` | Pre-landing PR review |
| `/ship` | Ship workflow: tests, review, changelog, PR |
| `/land-and-deploy` | Merge PR, wait for CI, verify production |
| `/canary` | Post-deploy canary monitoring |
| `/benchmark` | Performance regression detection |
| `/investigate` | Systematic debugging with root cause analysis |
| `/office-hours` | YC-style forcing questions for startups/builders |
| `/plan-ceo-review` | CEO/founder-mode plan review |
| `/plan-eng-review` | Eng manager plan review |
| `/plan-design-review` | Designer's eye plan review |
| `/autoplan` | Auto-review pipeline (CEO + design + eng) |
| `/retro` | Weekly engineering retrospective |
| `/document-release` | Post-ship documentation update |
| `/codex` | OpenAI Codex CLI: review, challenge, consult |
| `/cso` | Chief Security Officer audit |
| `/setup-browser-cookies` | Import browser cookies for authenticated testing |
| `/setup-deploy` | Configure deployment settings |
| `/careful` | Safety guardrails for destructive commands |
| `/freeze` | Restrict edits to a specific directory |
| `/unfreeze` | Clear freeze boundary |
| `/guard` | Full safety: careful + freeze combined |
| `/gstack-upgrade` | Upgrade gstack to latest version |

## Skill routing

When the user's request matches an available skill, ALWAYS invoke it using the Skill
tool as your FIRST action. Do NOT answer directly, do NOT use other tools first.
The skill has specialized workflows that produce better results than ad-hoc answers.

Key routing rules:
- Product ideas, "is this worth building", brainstorming → invoke office-hours
- Bugs, errors, "why is this broken", 500 errors → invoke investigate
- Ship, deploy, push, create PR → invoke ship
- QA, test the site, find bugs → invoke qa
- Code review, check my diff → invoke review
- Update docs after shipping → invoke document-release
- Weekly retro → invoke retro
- Design system, brand → invoke design-consultation
- Visual audit, design polish → invoke design-review
- Architecture review → invoke plan-eng-review
- Save progress, checkpoint, resume → invoke checkpoint
- Code quality, health check → invoke health
