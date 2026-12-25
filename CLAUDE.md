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
`www/js/{protocol/wasm_glue*,voxel/voxel_glue*,quantum/quantum_glue*,sdk-runtime/ui_validate_glue*}` ani
`www/js/generated/`. Są generowane lokalnie przez build; walidator workspace
sprawdza indeks Git i odrzuca ich ponowne dodanie, również przez `git add -f`.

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

## Configuration

`--config <toml>`. Sections: `[server]`, `[server.mtls]`, `[server.tls]`, `[protocols.quic]`,
`[mesh]`, `[load_balancing]`, `[monitoring]`. Default HTTPS/QUIC port **8090**.

`[server.mtls]` (optional) - Service-to-Core mTLS pinning for `/core/frame/pickup`.
Production: `pickup_required = true` + at least one `client_cert_fingerprints` (SHA-256 hex).

HTTPS certificate - ONE for every port (console/API, S3 instances): `api/tls_store.rs` is the
`ResolvesServerCert` each listener gets, over `<data>/tls/{cert,key}.pem` (key 0600, never in
the database). A new https listener takes `tls_store::node()`, never the files. The node makes
its own (`api/tls_identity.rs`, rcgen, EC P-256, CN = hostname, SANs = localhost + hostname +
every local IP + `[server.tls] extra_sans`) and renews ONLY those (fingerprints in
`<data>/tls/automatic.txt`). A certificate it did not make is never overwritten: Settings → TLS
installs one after `api/tls_check.rs` accepts it (live, no restart) or goes back to automatic,
keeping copies of the replaced files; a stored one that cannot be used is left in place and the
node serves an in-memory certificate for that process. Mesh links have their own identity
(raw public keys) and do not depend on this certificate.

`[mesh] iroh_relay_url` - a non-empty value is the relay, `""` is no relay (and no DHT, no port
mapping), a missing key is the default one. The console setting `mesh.iroh_relay_url` wins once
an administrator changes it there; nothing else writes it. `[mesh] static_peers` (`host:port`)
says where to look for PAIRED nodes (`mesh/static_peers.rs`), it is not a grant of trust.

`/v1/models` reports `supports_embeddings` and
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

A picture (`ChatStreamRequest.picture`) goes to a model with its own question and is kept nowhere
(`dispatch/picture.rs`). It is staged by the chunked upload of `documents`, belongs to the connection
and the person that sent it, and is taken over once; `HeldPicture` (`routing/streaming.rs`) drops it
when the run ends in any way. The conversation, the log and Events get its size and digest at most,
and later turns tell the model that it can no longer see it. `picture::readers` answers which models
read it from the same routing, rights and data protection the run obeys; the console asks before it
sends, so the refusal and the substitute model are never a surprise. A model outside this server gets
no picture, because its content cannot be inspected.

**A stop and a save never race.** A stop cancels the token of the execution, and every write that ends
one (`insert_conversation_messages`, `conclude_conversation_turn`) checks that token under the writer,
inside its IMMEDIATE transaction. Whoever reads after the stop through the same writer reads the final
state, so nobody waits for a stream and no lock is held across one. The browser never guesses: after a
stop, an error, a lost link or a reload it asks `ChatTurnsRequest` and `applyTurn`
(`apply` in `tentaflow-console/src/chat/kept.rs`) shows what it is told. A save committed before the stop stands and is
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
Ledger pending work is indexed, not scanned: `FjallStore` keeps an in-memory index of unacknowledged outbox rows and unapplied inbox rows (per-author chains in `node_seq` order, merged by HLC, with the inbox writes of an addon store that does not answer held apart per (org, addon) and tried with one write per maintenance tick; rebuilt on open and after a partition reset), because applied/acked rows are never pruned and a scan would grow with every op ever written. Every write path updates it under the same lock as the read-modify-write. A core write, an ACK and a repair request wake the push scheduler (`wake_push_scheduler`, 150 ms debounce) instead of waiting for the 5 s tick; the permission backfill runs single-flight off the scheduler task. An outbox row whose target is refused before it is sent is removed, never marked acknowledged: the backfill passes over every target that has a row, so an acknowledged one would keep the operation from a target that is allowed again. An addon instance replicated disabled still gets its aliases materialized (`materialize_installed_instance`), since an alias has one owner and the enable path runs on one node only.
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
with the donor's rows (`take_over_row_versions`), so neither undoes a change it has not seen. A version the
snapshot carries without its row is a deletion: the import takes an older row away, accounts too (after the
merge by e-mail), and a row changed here since stays and goes back to the donor with what went there only
with it, just above the version known here (`carry_what_went_with`), but never with a right: such an account
is in no group and organization and such a group has no members, on every node, because the import writes the
removals (`end_members`, `end_org_membership`), always above the last version known, and the reseed states
them. A membership of a group goes by a foreign key with its group or account and keeps its version, so no
node can tell that loss from a removal, not even its own. The membership of an organization has no such key:
deleting an account ends it in a write of its own (`remove_account_memberships_tx`). A field that grants or
withdraws access and that most writes of its row do not state has an order of its own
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
Protocol `SCHEMA_VERSION` 38 (`tentaflow-protocol/src/envelope.rs`) - old/new binaries reject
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
7. **One look for everything.** New screens, windows, settings and addon views follow
   `mockups_unified/README.md`: only controls of `tentaflow-view` (Rust), a picture first and code
   after the owner's clear yes, phone and desktop together, everything animated, nothing of its
   own on a screen. Present JavaScript screens stay as they are until they are replaced one by one.
   **Fixing one of them: always use `tf-*` web components - never roll your own UI primitive.** 60+ components in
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
