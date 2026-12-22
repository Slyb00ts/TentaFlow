# tentaflow-infer (FORGE)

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
