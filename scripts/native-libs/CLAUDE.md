# Native libraries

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
