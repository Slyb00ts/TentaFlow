# CLAUDE.md

Guidance for Claude Code (claude.ai/code) working in this repo. This file holds **invariants,
traps and rules** - not change history. Measurements, plans and phase reports live in `docs/`
and `tentaflow-infer/docs/`.

## Module guidance (read before working there)

Invariants of a single module live in a `CLAUDE.md` beside its code and load when work happens
in that directory. When a change touches one of the related paths below from elsewhere, read
the file first.

- `scripts/CLAUDE.md` - Windows build traps, release archives, install/service/update contract
  (also `.github/workflows/`, `tentaflow/src/update.rs`, `receipt.rs`, `windows_host.rs`).
- `scripts/native-libs/CLAUDE.md` - `versions.env`, native library builds, symbol isolation,
  one ONNX Runtime per process (also every `build.rs` that links or copies a native library).
- `tentaflow-wrappers/CLAUDE.md` - llama.cpp / whisper wrappers, engine anti-hang contract, MLX
  bridge signature (also `tentaflow-core/src/inference/`).
- `tentaflow-infer/CLAUDE.md` - FORGE engine, Mojo kernels, NVFP4, speculative decoding.
- `tentaflow-containers/CLAUDE.md` - service containers, vLLM/SGLang pins and recipes (also
  `tentaflow-core/src/deploy/vllm_recipes.rs`, `services/deploy/gpu_topology.rs`).
- `tentaflow-core/src/project_studio/CLAUDE.md` - Projekty: wire contract, knowledge scope, RAG
  flows, TentaGraf, footnotes, testing (also `services/{knowledge,tentagraf,vector,document}/`,
  `flows/rag/`, `routing/chat_template.rs`, `www/js/modules/project-studio.js`).
- `tentaflow-core/src/meeting/CLAUDE.md` - Meeting Bot (also `services/runtime/reverse_listener.rs`,
  `tentaflow-containers/agents/native/teams-bot/`).
- `tentaflow-core/src/ml_studio/CLAUDE.md` - training tracks (also `tentaflow-containers/training/`).
- `tentaflow-core/src/processes/CLAUDE.md` - BPMN (also `dispatch/processes.rs`,
  `tentaflow-protocol/src/processes.rs`, `www/js/modules/flows-builder/`).
- `tentaflow-core/src/compliance/CLAUDE.md` - Compliance Core.
- `tentaflow-core/src/tentanas/CLAUDE.md` - Elastic execution contract (also `tentanas-helper/`).
- `tentaflow-core/www/js/modules/tentanas/CLAUDE.md` - TentaNas navigation and operation
  freshness (also `www/js/modules/tentanas.js`, `tests/e2e/tentanas-targets.spec.js`).
- `tests/infra/tentanas-vm/CLAUDE.md` - private VM for operational tests.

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
`www/js/{protocol/wasm_glue*,voxel/voxel_glue*,quantum/quantum_glue*}` ani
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
| `inference-diarization` | speaker diarization (tentaflow-voice) |
| `gpu-cuda` | CUDA accel for llama.cpp + whisper |
| `gpu-vulkan` | Vulkan for llama.cpp + portable WGPU vision backend |
| `vision-cuda` | Burn vision CUDA backend + zero-copy CUDA preprocessing |
| `vision-ort` | ORT/TensorRT/CUDA for the main vision path; pulled in by `gpu-cuda` |
| `test-support` | exposes `flow_engine::node_adapter::test_support` (for benches) |

## Distribution editions (`tentaflow` crate)

`full` (default) is the historical set: cameras, vision, whisper, sherpa, Supertonic,
diarization. `slim` is `--no-default-features`: gateway, mesh, flow engine, dashboard,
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
`execute_blocking` (full DAG) and `execute_streaming` (LLM streaming). User-defined flows are validated
(R1–R8) on save in `dispatch/handlers.rs`. `FlowDispatcher` resolves a flow per
`{model}:{service_type}:{modality}` or falls back to a synthetic flow (`synthetic.rs`).

Embedded streaming + tools does not work - a streaming LLM node runs WITHOUT tools.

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
Ledger pending work is indexed, not scanned: `FjallStore` keeps an in-memory FIFO index of unacknowledged outbox rows and unapplied inbox rows (rebuilt on open and after a partition reset), because applied/acked rows are never pruned and a scan would grow with every op ever written. Every write path updates it under the same lock as the read-modify-write. A core write, an ACK and a repair request wake the push scheduler (`wake_push_scheduler`, 150 ms debounce) instead of waiting for the 5 s tick; the permission backfill runs single-flight off the scheduler task. An addon instance replicated disabled still gets its aliases materialized (`materialize_installed_instance`), since an alias has one owner and the enable path runs on one node only.
Model aliases (`core.model_alias`) are keyed by NAME, never by the local `id`; every write goes through
`repository` capture helpers, and the receiver refreshes the router cache after apply. An addon-owned alias
(`model_alias_owners.owner_type = 'addon'`) is node-local: not captured, never overwritten or deleted by a
peer. A platform-seeded alias (`db::seed::is_platform_seeded_alias`) replicates its binding but never its
removal. `backfill_model_alias_captures` (startup, marker-guarded) seeds the ledger from pre-existing rows.

## Mesh

First-contact pairing over iroh ALPN `tentaflow-pairing/v2` (len-prefixed CBOR); the handler
verifies `sender_node_id == iroh remote_id` and the Ed25519 key. Trust state lives in
`peer_persisted` / `peer_hints`. HMAC issuer keys mirror to trust-paired peers
(`MESH_MSG_HMAC_KEYS_SYNC`), in-memory only (revoke leaves no stale verifier). Cross-node
frame pickup proxies frame bytes over the mesh stream.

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

Native packages may declare `[[install_step]]` (`addon/install_steps.rs`): the Addons install UI
(`www/js/modules/addons/install-steps.js`) renders each step's field schema (`select`,
`multiselect`, `checkbox`, `text`; static options) after the instance exists and runs it through
`AddonInstancePayload::ReqInstallStep` → `NativeAppHooks::install_step`. The instance stays
installed whatever a step reports; a failed step is shown as failed with a re-run, hooks must be
idempotent, and an `Err` from a hook reaches the wizard as `failed`. Step ids, field types and
key shapes are validated at manifest load; `bundled.rs` tests check the hook and that every key exists in all five locales.

Notable bundled addons: `eureka`, `company-lookup`, `contacts` (CRM source of truth), `memory`,
`embeddings-chunker`, `notes` (note graph in its own SQLite + zvec namespaces, vector deletes
through a durable `vector_outbox`, hybrid RRF search), `deep-research` (thin facade over the web-research service).
Protocol `SCHEMA_VERSION` 33 (`tentaflow-protocol/src/envelope.rs`) - old/new binaries reject
each other on handshake; rebuild all mesh nodes together.

### Web research

`tentaflow-core/src/web_research/` is the central public-web service for addons (scope
`web.research`, SDK `web_*` wrappers): search providers (`searxng`, `duckduckgo`, `brave`,
`tavily`), public URL reading with DNS pinning / redirect revalidation / body limits, and batch
`read_search_results` (`search_limit` = candidate pool, keep reading until `read_limit` pages
succeed).

Provider resolution when the request omits `provider`: local running `searxng` service →
otherwise a visible remote `searxng` in the mesh registry via `MeshCommandType::WebResearch`
(so mobile nodes need no direct HTTP to another node's loopback) → otherwise public DuckDuckGo
HTML. Page URLs from search always go through the public-URL SSRF guard.

Reading is not a tag-stripper: `reader.rs` fetches only public readable content types, then
`extract.rs` runs `readability` (no independent HTTP client), falling back to local semantic
block scoring. Responses carry extraction method, char/word counts and `quality_score`.
`mode="auto"` uses Browser Renderer when one is reachable, `mode="browser"` requires it,
`mode="static"` forces the HTTP/readability path.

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

## Dashboard Settings

`Settings → Dostępy zewnętrzne`: external secrets (`hf_token`, `ngc_api_key`, container
registries) saved via the binary protocol with `is_secret`; listing returns `<redacted>` for
non-empty secrets. The vLLM recommender uses the stored `hf_token` to fetch `config.json` from
gated repos without persisting the token in the deployment config.

## Conventions

- Code comments, variable/function names, commit messages: **English**. Commit format:
  `[type]: description`.
- **NO AI / Claude attribution anywhere** - not in commits (`Co-Authored-By`), PR bodies, or code.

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
