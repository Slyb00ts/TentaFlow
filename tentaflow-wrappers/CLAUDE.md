# Inference wrappers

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
  (`embedded_llm_model_name` derives it from the service row). The MLX Swift bridge is one object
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
