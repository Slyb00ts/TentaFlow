#!/usr/bin/env bash
# =============================================================================
# File: scripts/native-libs/build-onnxruntime.sh
# Purpose: Provisions ONNX Runtime into native-libs/<platform>/. Default mode
#          downloads Microsoft's official NuGet packages (GPU variant on
#          linux-x86_64 and on Windows hosts with an NVIDIA GPU: the runtime
#          plus the CUDA/TensorRT provider libs, so the `ort` crate with
#          load-dynamic can register TensorRT/CUDA EPs). `--from-source` builds
#          from the pinned tag with native SM cubins.
#
# Microsoft took the microsoft/onnxruntime repository off GitHub, so its
# release archives no longer exist. NuGet is the one remaining official source
# of prebuilt runtimes: `Microsoft.ML.OnnxRuntime` carries the headers and the
# CPU runtime of every desktop platform, `Microsoft.ML.OnnxRuntime.Gpu.Linux` /
# `.Gpu.Windows` the x64 CUDA 13 runtime with its providers (no headers, so the
# CPU package is always fetched for them). NuGet names the runtimes without a
# version; the layout below restores the versioned file plus its SONAME /
# install-name links that the consumers rely on.
#
# Every version and checksum used here (ONNX Runtime packages, the aarch64 GPU
# wheel, TensorRT/cuDNN/CUDA wheels) comes from scripts/versions.env.
#
# NVIDIA B300 (Blackwell Ultra, SM_103) notes:
#   - SM_103 needs the CUDA 13 toolchain and TensorRT >= 10.13. The official
#     GPU packages are built against CUDA 13 / cuDNN 9 and their TensorRT EP
#     loads nvinfer 10 at runtime. There is no CUDA 12 build of ONNX Runtime
#     anywhere any more: a host whose driver tops out at CUDA 12 is refused.
#   - The TensorRT + cuDNN runtimes are vendored below, so the only host
#     requirement left is an NVIDIA R580+ driver (CUDA 13 compatible). If the
#     TRT EP still cannot load at runtime, detector code falls back to the
#     CUDA EP gracefully.
#   - Prebuilt CUDA 13 binaries carry PTX, so kernels JIT-compile on new SMs
#     like SM_103. That works but slows the first session load; `--from-source`
#     compiles native SM_103 cubins (CMAKE_CUDA_ARCHITECTURES=103) for fast
#     startup. Prebuilt stays the default because it needs no local CUDA/TRT
#     build toolchain.
#
# NVIDIA GB10 (Grace-Blackwell, DGX Spark, aarch64/sbsa, SM_121) notes:
#   - Microsoft ships NO aarch64 ONNX Runtime GPU package — only x64 GPU
#     packages. The aarch64 GPU runtime comes from the official PyPI
#     `onnxruntime-gpu` manylinux aarch64 wheel of the same ONNXRUNTIME_REF,
#     built against CUDA 13 (cudart/cublas 13) with cuDNN 9 loaded at run time.
#     Its `libonnxruntime_providers_cuda.so` carries SASS for sm_87, sm_89,
#     sm_90a, sm_100, sm_110a and sm_120 and no PTX (cuobjdump); sm_120 SASS
#     also runs on GB10's sm_121, so GB10 and GH200 run native kernels, while
#     Ampere (sm_80/sm_86) has no CUDA EP.
#   - The base libonnxruntime.so comes from the SAME wheel so the provider
#     bridge ABI matches (provider libs are NOT ABI-stable across ORT minors).
#     The wheel has no C headers; they come from Microsoft's CPU NuGet
#     package of the same version, which sherpa-onnx compiles against.
#   - The wheel has no TensorRT EP, so TensorRT is never vendored on aarch64.
#     GB10 hosts have the CUDA 13 sbsa toolkit at /usr/local/cuda (in
#     ldconfig), so only cuDNN 9 (aarch64) is vendored by default; the toolkit
#     runtime libs resolve from the host (TENTAFLOW_SKIP_CUDA_VENDOR=0 vendors
#     them too).
#
# Self-contained GPU runtime (no system TensorRT/cuDNN on the target host):
#   When the CUDA-13 GPU variant is selected, the script additionally vendors
#   the TensorRT, cuDNN and CUDA toolkit runtime libs from the official NVIDIA
#   wheels (pypi.nvidia.com, no login) into lib-dynamic/, flat, so
#   tentaflow/build.rs copies them next to the binary. Linux resolves them via
#   rpath/$ORIGIN, Windows through the executable's directory (first in the DLL
#   search order). Vendored set:
#     TensorRT: nvinfer 10, nvinfer_plugin 10, nvonnxparser 10 and the builder
#               resources (per-SM since TRT 10.15; the ptx one always)
#     cuDNN 9:  cudnn + every split lib it loads (ops/cnn/adv/graph/heuristic/
#               engines_*)
#     CUDA toolkit runtime (the EPs need these and a driver-only host has none
#     of them): cudart 13, cublas + cublasLt 13, cufft 12, curand 10.
#   This is ~3 GB on disk (and again next to the binary). Opt-outs:
#   TENTAFLOW_SKIP_TRT_VENDOR=1 skips ALL vendoring (system TRT+cuDNN+CUDA
#   toolkit expected); TENTAFLOW_SKIP_CUDA_VENDOR=1 skips only the CUDA
#   toolkit libs (host has the toolkit but no TensorRT/cuDNN).
#
# Env knobs:
#   ONNXRUNTIME_MODE       dynamic (default) | source
#   ONNXRUNTIME_GPU        1 | 0. Default: 1 on linux-x86_64, on Windows 1 only
#                          when an NVIDIA GPU is visible (the GPU package plus
#                          its NVIDIA runtimes is ~3 GB a Vulkan box never uses)
#   ONNXRUNTIME_CUDA       auto (default) | 13 — CUDA line of the prebuilt GPU
#                          runtime; 13 is the only one published, 12 is refused
#   ONNXRUNTIME_CUDA_ARCHS CMAKE_CUDA_ARCHITECTURES for source builds
#                          (default: 103 = B300)
#   CUDA_HOME / TENSORRT_HOME  toolchain roots for source builds
#   TENTAFLOW_SKIP_TRT_VENDOR  1 = do not vendor TensorRT/cuDNN/CUDA wheels
#   TENTAFLOW_SKIP_TENSORRT_VENDOR 1 = vendor cuDNN (+CUDA) but NOT TensorRT
#                          (CUDA EP only). Default 0; always 1 on aarch64.
#   TENSORRT_SMS           builder-resource buckets: auto (default) | all |
#                          comma list (sm75,sm80,sm86,sm89,sm90,sm100,sm120);
#                          the ptx resource is always included. Cross-
#                          provisioning for B300: TENSORRT_SMS=sm100.
#   TENTAFLOW_SKIP_CUDA_VENDOR 1 = do not vendor CUDA toolkit runtime libs
# =============================================================================

set -euo pipefail
SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
source "$SCRIPT_DIR/common.sh"

PLATFORM=""
MODE="${ONNXRUNTIME_MODE:-dynamic}"
while [ "$#" -gt 0 ]; do
  case "$1" in
    --from-source)
      MODE="source"
      shift
      ;;
    *)
      if [ -z "$PLATFORM" ]; then
        PLATFORM="$1"
        shift
      else
        echo "Unknown argument: $1" >&2
        exit 1
      fi
      ;;
  esac
done
PLATFORM="${PLATFORM:-$(detect_platform)}"

# The `ort` crate (supertonic TTS + vision detectors) needs ORT >= 1.24
# (api-24). On Linux sherpa-onnx links this same shared runtime, so it must be
# provisioned before build-sherpa-onnx.sh runs.
ONNXRUNTIME_REF="$(require_version ONNXRUNTIME_REF)"
prepare_layout "$PLATFORM"
require_cmd git

# NVIDIA wheels: platform tag in the wheel filename and the key suffix of their
# checksums in versions.env.
case "$PLATFORM" in
  linux-x86_64)   WHEEL_TAG="x86_64";    NVIDIA_PLATFORM="LINUX_X86_64" ;;
  linux-aarch64)  WHEEL_TAG="aarch64";   NVIDIA_PLATFORM="LINUX_AARCH64" ;;
  windows-x86_64) WHEEL_TAG="win_amd64"; NVIDIA_PLATFORM="WINDOWS_X86_64" ;;
  *)              WHEEL_TAG="";          NVIDIA_PLATFORM="" ;;
esac

# Fails unless the file's SHA-256 equals the expected value.
verify_checksum() {
  local path="$1" expected="$2" actual
  actual="$(sha256_of "$path")"
  if [ "$actual" != "$expected" ]; then
    echo "ERROR: SHA-256 mismatch for $(basename "$path")" >&2
    echo "  expected: $expected (scripts/versions.env)" >&2
    echo "  actual:   $actual" >&2
    rm -f "$path"
    echo "Removed $path (corrupted or tampered download); run again to re-download." >&2
    return 1
  fi
  echo ">>> SHA-256 verified: $(basename "$path")"
}

download_cached() {
  local url="$1"
  local dest="$2"
  if [ ! -f "$dest" ] || [ "${TENTAFLOW_NATIVE_UPDATE:-0}" = "1" ]; then
    echo ">>> Downloading $url"
    curl -fL "$url" -o "$dest"
  fi
}

# Resolves the wheel filename for a package/version from the NVIDIA simple
# index — the manylinux platform tag varies per package/version (e.g. TRT is
# manylinux_2_28_x86_64 vs manylinux_2_35_aarch64), so it cannot be
# reconstructed from the version alone.
resolve_nvidia_wheel() {
  local package="$1"
  local version="$2"
  local underscored="${package//-/_}"
  local filename
  filename="$(curl -fsSL --max-time 30 "https://pypi.nvidia.com/$package/" \
    | grep -oE "href=\"${underscored}-${version}-[^\"#]*${WHEEL_TAG}[^\"#]*\\.whl" \
    | head -n1 | sed 's/^href="//')"
  if [ -z "$filename" ]; then
    echo "ERROR: no $WHEEL_TAG wheel for $package==$version on pypi.nvidia.com" >&2
    return 1
  fi
  printf '%s\n' "$filename"
}

# Downloads and verifies one ONNX Runtime NuGet package of ONNXRUNTIME_REF;
# prints its local path. $2 names its checksum key in versions.env.
fetch_ort_nuget() {
  local id="$1" checksum_key="$2" version lower expected path
  version="${ONNXRUNTIME_REF#v}"
  lower="$(printf '%s' "$id" | tr 'A-Z' 'a-z')"
  expected="$(pinned_checksum "$checksum_key" ONNXRUNTIME_REF)" || return 1
  path="$NATIVE_CACHE/downloads/$lower.$version.nupkg"
  download_cached "https://api.nuget.org/v3-flatcontainer/$lower/$version/$lower.$version.nupkg" "$path" >&2 || return 1
  verify_checksum "$path" "$expected" >&2 || return 1
  printf '%s\n' "$path"
}

# Downloads and verifies one NVIDIA wheel; prints its local path.
# $2 names the version variable, $3 the component in its checksum key
# (NVIDIA_WHEEL_SHA256_<component>_<platform>).
fetch_nvidia_wheel() {
  local package="$1" version_key="$2" component="$3"
  local version wheel path expected
  version="$(require_version "$version_key")"
  expected="$(pinned_checksum "NVIDIA_WHEEL_SHA256_${component}_${NVIDIA_PLATFORM}" "$version_key")" || return 1
  wheel="$(resolve_nvidia_wheel "$package" "$version")" || return 1
  path="$NATIVE_CACHE/downloads/$wheel"
  download_cached "https://pypi.nvidia.com/$package/$wheel" "$path" >&2 || return 1
  verify_checksum "$path" "$expected" >&2 || return 1
  printf '%s\n' "$path"
}

# Extracts zip members matching a python regex flat (basename only) into a
# directory, with file mode $4 (octal, default 755). Wheels and NuGet packages
# are plain zips; Python is already a script prerequisite.
extract_zip_members() {
  local zip_path="$1"
  local pattern="$2"
  local dest="$3"
  local mode="${4:-755}"
  ARCHIVE="$zip_path" PATTERN="$pattern" DEST="$dest" MODE="$mode" "$(python_cmd)" - <<'PYEOF'
import os, re, sys, zipfile
pattern = re.compile(os.environ["PATTERN"])
dest = os.environ["DEST"]
mode = int(os.environ["MODE"], 8)
extracted = []
with zipfile.ZipFile(os.environ["ARCHIVE"]) as zf:
    for info in zf.infolist():
        if info.is_dir() or not pattern.search(info.filename):
            continue
        target = os.path.join(dest, os.path.basename(info.filename))
        with zf.open(info) as src, open(target, "wb") as out:
            while chunk := src.read(1 << 20):
                out.write(chunk)
        os.chmod(target, mode)
        extracted.append((os.path.basename(info.filename), info.file_size))
if not extracted:
    print(f"ERROR: no members matching {pattern.pattern} in {os.environ['ARCHIVE']}", file=sys.stderr)
    sys.exit(1)
for name, size in sorted(extracted):
    print(f"    {size / 1e6:9.1f} MB  {name}")
PYEOF
}

# Python's zipfile needs a native path on Windows.
native_path() {
  if is_windows_host; then cygpath -w "$1"; else printf '%s\n' "$1"; fi
}

# Maps the host GPU compute capability to a TRT builder-resource bucket.
# B300 (Blackwell Ultra) reports cap 10.3 -> the sm100 datacenter-Blackwell
# resource. No GPU on the provisioning host defaults to sm100 because B300 is
# the primary cross-provisioning target (override with TENSORRT_SMS).
detect_trt_sm_bucket() {
  local cap
  cap="$(nvidia-smi --query-gpu=compute_cap --format=csv,noheader 2>/dev/null | head -n1 | tr -d ' \r' || true)"
  case "$cap" in
    7.5) echo "sm75" ;;
    8.0|8.7) echo "sm80" ;;
    8.6) echo "sm86" ;;
    8.9) echo "sm89" ;;
    9.*) echo "sm90" ;;
    10.*) echo "sm100" ;;
    12.*) echo "sm120" ;;
    "") echo "sm100" ;;
    *) echo "" ;;
  esac
}

# Library file patterns per platform. Linux wheels keep shared objects under
# nvidia/<pkg>/lib, Windows wheels keep DLLs under nvidia/<pkg>/bin.
if is_windows_host; then
  CUDA_MEMBER_DIR='nvidia/cu13/bin/x86_64'
  CUDNN_MEMBER='^nvidia/cudnn/bin/cudnn[a-z_]*64_9\.dll$'
  CUDNN_GLOB='cudnn*64_9.dll'
  TRT_GLOBS='nvinfer*.dll nvonnxparser*.dll'
  CUDA_GLOBS='cudart64_*.dll cublas64_*.dll cublasLt64_*.dll cufft64_*.dll curand64_*.dll'
else
  CUDA_MEMBER_DIR='nvidia/cu13/lib'
  CUDNN_MEMBER='^nvidia/cudnn/lib/libcudnn.*\.so\.9.*$'
  CUDNN_GLOB='libcudnn*.so*'
  TRT_GLOBS='libnvinfer*.so* libnvonnxparser*.so*'
  CUDA_GLOBS='libcudart*.so* libcublas*.so* libcufft*.so* libcurand*.so*'
fi

# Removes previously vendored files matching space-separated globs.
remove_vendored() {
  local lib_dir="$1" glob
  for glob in $2; do
    rm -f "$lib_dir"/$glob 2>/dev/null || true
  done
}

# Vendors the TensorRT + cuDNN + CUDA toolkit runtimes into lib-dynamic/ so
# the shipped binary needs nothing but the NVIDIA driver on the target host.
vendor_nvidia_runtimes() {
  if [ "${TENTAFLOW_SKIP_TRT_VENDOR:-0}" = "1" ]; then
    echo ">>> Skipping TensorRT/cuDNN/CUDA vendoring (TENTAFLOW_SKIP_TRT_VENDOR=1 — system TRT/cuDNN/CUDA expected on the target host)."
    return 0
  fi
  local lib_dir="$NATIVE_ROOT/$PLATFORM/lib-dynamic"
  local native_lib_dir wheel
  native_lib_dir="$(native_path "$lib_dir")"
  mkdir -p "$NATIVE_CACHE/downloads"
  local required_libs=()

  # --- TensorRT runtime. Skipped (CUDA EP only) when
  # TENTAFLOW_SKIP_TENSORRT_VENDOR=1 — default on aarch64/GB10 where sm_121
  # TRT is unproven; ort_common falls TensorRT->CUDA->CPU softly. ---
  remove_vendored "$lib_dir" "$TRT_GLOBS"
  if [ "${TENTAFLOW_SKIP_TENSORRT_VENDOR:-0}" = "1" ]; then
    echo ">>> Skipping TensorRT vendoring (TENTAFLOW_SKIP_TENSORRT_VENDOR=1 — CUDA EP only)."
  else
    wheel="$(fetch_nvidia_wheel tensorrt-cu13-libs TENSORRT_VENDOR_REF TENSORRT)" || return 1
    local sms="${TENSORRT_SMS:-auto}"
    local bucket_re
    case "$sms" in
      auto)
        local bucket
        bucket="$(detect_trt_sm_bucket)"
        if [ -z "$bucket" ]; then
          echo ">>> WARNING: unrecognized GPU compute capability — vendoring only the ptx builder resource (JIT on first engine build)." >&2
          bucket_re=""
        else
          bucket_re="|$bucket"
        fi
        ;;
      all) bucket_re="|sm[0-9]+" ;;
      *) bucket_re="|$(printf '%s' "$sms" | tr ',' '|')" ;;
    esac
    # The optional suffix group matches only ptx + the selected SM buckets;
    # the empty-suffix branch keeps a monolithic builder resource working.
    local trt_pattern
    if is_windows_host; then
      trt_pattern="^tensorrt_libs/(nvinfer_10\\.dll|nvinfer_plugin_10\\.dll|nvonnxparser_10\\.dll|nvinfer_builder_resource(_(ptx${bucket_re}))?_10\\.dll)$"
      required_libs+=(nvinfer_10.dll nvonnxparser_10.dll)
    else
      trt_pattern="^tensorrt_libs/(libnvinfer\\.so\\.10|libnvinfer_plugin\\.so\\.10|libnvonnxparser\\.so\\.10|libnvinfer_builder_resource(_(ptx${bucket_re}))?\\.so\\..*)$"
      required_libs+=(libnvinfer.so.10 libnvonnxparser.so.10)
    fi
    echo ">>> Vendoring TensorRT $TENSORRT_VENDOR_REF runtime (builder resources: ptx${bucket_re//|/, }):"
    extract_zip_members "$(native_path "$wheel")" "$trt_pattern" "$native_lib_dir" || return 1
    # A builder resource MUST have landed: either a monolithic file or at least
    # one per-SM/ptx variant. A typo in TENSORRT_SMS would otherwise ship a
    # runtime that cannot build engines.
    if ! ls "$lib_dir"/*nvinfer_builder_resource* >/dev/null 2>&1; then
      echo "ERROR: no nvinfer_builder_resource* extracted — check TENSORRT_SMS ('$sms') against the wheel contents." >&2
      return 1
    fi
  fi

  # --- cuDNN 9: the loader lib dlopens the split libs, so the whole set. ---
  wheel="$(fetch_nvidia_wheel nvidia-cudnn-cu13 CUDNN_VENDOR_REF CUDNN)" || return 1
  remove_vendored "$lib_dir" "$CUDNN_GLOB"
  echo ">>> Vendoring cuDNN $CUDNN_VENDOR_REF runtime:"
  extract_zip_members "$(native_path "$wheel")" "$CUDNN_MEMBER" "$native_lib_dir" || return 1
  if is_windows_host; then required_libs+=(cudnn64_9.dll); else required_libs+=(libcudnn.so.9); fi

  # --- CUDA toolkit runtime libs the EPs need (a driver-only host has no
  # toolkit): cudart, cublas/cublasLt, cufft, curand. nvblas and cufftw are
  # deliberately excluded — nothing in the EP chain references them. ---
  if [ "${TENTAFLOW_SKIP_CUDA_VENDOR:-0}" = "1" ]; then
    echo ">>> Skipping CUDA toolkit runtime vendoring (TENTAFLOW_SKIP_CUDA_VENDOR=1 — system CUDA toolkit expected on the target host)."
  else
    remove_vendored "$lib_dir" "$CUDA_GLOBS"
    local component package version_key linux_re windows_re
    while read -r component package version_key linux_re windows_re; do
      wheel="$(fetch_nvidia_wheel "$package" "$version_key" "$component")" || return 1
      echo ">>> Vendoring $package ${!version_key}:"
      if is_windows_host; then
        extract_zip_members "$(native_path "$wheel")" "^$CUDA_MEMBER_DIR/($windows_re)\$" "$native_lib_dir" || return 1
      else
        extract_zip_members "$wheel" "^$CUDA_MEMBER_DIR/($linux_re)\$" "$lib_dir" || return 1
      fi
    done <<'EOF'
CUDART nvidia-cuda-runtime CUDART_VENDOR_REF libcudart\.so\..* cudart64_13\.dll
CUBLAS nvidia-cublas CUBLAS_VENDOR_REF libcublas(Lt)?\.so\..* cublas(Lt)?64_13\.dll
CUFFT nvidia-cufft CUFFT_VENDOR_REF libcufft\.so\..* cufft64_12\.dll
CURAND nvidia-curand CURAND_VENDOR_REF libcurand\.so\..* curand64_10\.dll
EOF
    if is_windows_host; then
      required_libs+=(cudart64_13.dll cublas64_13.dll cublasLt64_13.dll cufft64_12.dll curand64_10.dll)
    else
      required_libs+=(libcudart.so.13 libcublas.so.13 libcublasLt.so.13 libcufft.so.12 libcurand.so.10)
    fi
  fi

  # --- Post-vendor sanity: every library the EPs load must be in the
  # vendored dir (exactly what $ORIGIN / the executable directory gives the
  # binary). ---
  local missing=0 lib
  for lib in "${required_libs[@]}"; do
    if [ ! -f "$lib_dir/$lib" ]; then
      echo "ERROR: vendored $lib missing in $lib_dir" >&2
      missing=1
    fi
  done
  [ "$missing" -eq 0 ] || return 1
  if ! is_windows_host && command -v ldd >/dev/null 2>&1; then
    local provider unresolved
    for provider in libonnxruntime_providers_tensorrt.so libonnxruntime_providers_cuda.so; do
      [ -f "$lib_dir/$provider" ] || continue
      unresolved="$(LD_LIBRARY_PATH="$lib_dir" ldd "$lib_dir/$provider" 2>/dev/null | grep 'not found' | awk '{print $1}' | tr '\n' ' ' || true)"
      if [ -n "$unresolved" ]; then
        echo ">>> NOTE: $provider still resolves these from the target host: $unresolved" >&2
      else
        echo ">>> $provider resolves fully against the vendored lib-dynamic."
      fi
    done
  fi
  local vendored_size
  # shellcheck disable=SC2086 # the globs are meant to expand
  vendored_size="$(cd "$lib_dir" && du -shc $TRT_GLOBS $CUDNN_GLOB $CUDA_GLOBS 2>/dev/null | tail -n1 | awk '{print $1}' || true)"
  echo ">>> Vendored NVIDIA runtimes total: $vendored_size"
  if [ "${TENTAFLOW_SKIP_TENSORRT_VENDOR:-0}" != "1" ]; then
    append_manifest_library "$PLATFORM" "tensorrt-runtime" "dynamic" "$TENSORRT_VENDOR_REF" \
      "Vendored from tensorrt-cu13-libs wheel (nvinfer/plugin/onnxparser + builder resources); TENTAFLOW_SKIP_TRT_VENDOR=1 skips."
  fi
  append_manifest_library "$PLATFORM" "cudnn-runtime" "dynamic" "$CUDNN_VENDOR_REF" \
    "Vendored from nvidia-cudnn-cu13 wheel (full split-lib set, ~1 GB)."
  if [ "${TENTAFLOW_SKIP_CUDA_VENDOR:-0}" != "1" ]; then
    append_manifest_library "$PLATFORM" "cuda-runtime" "dynamic" \
      "cudart=$CUDART_VENDOR_REF cublas=$CUBLAS_VENDOR_REF cufft=$CUFFT_VENDOR_REF curand=$CURAND_VENDOR_REF" \
      "Vendored CUDA toolkit runtime (cudart/cublas/cublasLt/cufft/curand, ~1 GB); TENTAFLOW_SKIP_CUDA_VENDOR=1 skips. Total vendored NVIDIA runtimes: $vendored_size."
  fi
}

# True when an NVIDIA GPU is visible on this host (drives GPU-provider vendoring
# so a plain build-all run auto-provisions the GPU stack only where it helps).
gpu_present() {
  nvidia-smi -L >/dev/null 2>&1
}

# Replaces the CPU runtime with the base runtime + shared/cuda providers of
# the official `onnxruntime-gpu` aarch64 wheel (all from one wheel, so the
# provider-bridge ABI matches).
provision_aarch64_gpu_ort() {
  local lib_dir="$NATIVE_ROOT/$PLATFORM/lib-dynamic"
  local wheel_name wheel_path expected
  wheel_name="$(basename "$ONNXRUNTIME_AARCH64_GPU_URL")"
  # The URL is a content-addressed PyPI path, so it cannot follow an
  # overridden ONNXRUNTIME_REF by itself; a mismatch would pair the wheel with
  # headers of another version.
  case "$wheel_name" in
    onnxruntime_gpu-"${ONNXRUNTIME_REF#v}"-*) ;;
    *)
      echo "ERROR: ONNXRUNTIME_AARCH64_GPU_URL ($wheel_name) is not ONNX Runtime ${ONNXRUNTIME_REF#v}." >&2
      return 1
      ;;
  esac
  wheel_path="$NATIVE_CACHE/downloads/$wheel_name"
  expected="$(pinned_checksum ONNXRUNTIME_AARCH64_GPU_SHA256 ONNXRUNTIME_REF)" || return 1
  download_cached "$ONNXRUNTIME_AARCH64_GPU_URL" "$wheel_path" || return 1
  verify_checksum "$wheel_path" "$expected" || return 1
  clean_stale_runtime
  echo ">>> Vendoring aarch64 ONNX Runtime GPU ${ONNXRUNTIME_REF#v} (base + shared/cuda providers):"
  extract_zip_members "$wheel_path" \
    '^onnxruntime/capi/(libonnxruntime\.so\..*|libonnxruntime_providers_(shared|cuda)\.so)$' \
    "$lib_dir" || return 1
  link_runtime_sonames
  sanity_check_gpu_linux libonnxruntime_providers_shared.so libonnxruntime_providers_cuda.so
  append_manifest_library "$PLATFORM" "onnxruntime" "dynamic" "$ONNXRUNTIME_REF" \
    "aarch64 GPU wheel (PyPI onnxruntime-gpu, CUDA 13): CUDA provider with sm_87/sm_89/sm_90a/sm_100/sm_110a/sm_120 SASS, no TensorRT EP; headers from NuGet Microsoft.ML.OnnxRuntime; ONNXRUNTIME_GPU=0 -> its CPU-only runtime."
}

# The linker resolves -lonnxruntime through libonnxruntime.so (.dylib) and
# the loader resolves DT_NEEDED through the SONAME (the install name on macOS).
# Neither copy_matching nor zip extraction brings symlinks along, so both are
# recreated over the one versioned runtime file.
link_runtime_sonames() {
  local lib_dir="$NATIVE_ROOT/$PLATFORM/lib-dynamic" real soname link
  case "$PLATFORM" in
    macos-*)
      real="$(find "$lib_dir" -maxdepth 1 -type f -name 'libonnxruntime.*.dylib' | sort | tail -n1)"
      [ -n "$real" ] && soname="$(otool -D "$real" | sed -n '2s|^@rpath/||p')"
      link="libonnxruntime.dylib"
      ;;
    *)
      real="$(find "$lib_dir" -maxdepth 1 -type f -name 'libonnxruntime.so.*' | sort | tail -n1)"
      [ -n "$real" ] && soname="$(readelf -d "$real" | sed -n 's/.*(SONAME).*\[\(.*\)\].*/\1/p')"
      link="libonnxruntime.so"
      ;;
  esac
  if [ -z "$real" ]; then
    echo "ERROR: versioned libonnxruntime missing in $lib_dir" >&2
    return 1
  fi
  if [ -z "$soname" ] || [ "$soname" = "$(basename "$real")" ] || [ "$soname" = "$link" ]; then
    echo "ERROR: unexpected SONAME / install name '$soname' of $real" >&2
    return 1
  fi
  ln -sfn "$(basename "$real")" "$lib_dir/$soname"
  ln -sfn "$soname" "$lib_dir/$link"
  echo ">>> Runtime links: $link -> $soname -> $(basename "$real")"
}

# CUDA major the x64 GPU runtime is provisioned for. `auto` reads the
# driver-supported CUDA version from nvidia-smi (both the classic "CUDA
# Version:" and the newer "CUDA UMD Version:" header formats); no nvidia-smi
# means the package is provisioned for another machine and takes CUDA 13, the
# only line Microsoft still publishes.
detect_cuda_major() {
  local requested="${ONNXRUNTIME_CUDA:-auto}"
  if [ "$requested" != "auto" ]; then
    echo "$requested"
    return 0
  fi
  local detected
  detected="$(nvidia-smi 2>/dev/null | grep -oE 'CUDA[^:|]*Version[: ]+[0-9]+' | grep -oE '[0-9]+$' | head -n1 || true)"
  echo "${detected:-13}"
}

# Fails loudly when the GPU archive/build did not produce the provider libs
# named as arguments, and prints what actually landed in lib-dynamic.
sanity_check_gpu_linux() {
  local lib_dir="$NATIVE_ROOT/$PLATFORM/lib-dynamic"
  local main_so
  main_so="$(find "$lib_dir" -maxdepth 1 -name 'libonnxruntime.so.*' -type f | sort | tail -n1)"
  if [ -z "$main_so" ]; then
    echo "ERROR: libonnxruntime.so.* missing in $lib_dir" >&2
    return 1
  fi
  local missing=0
  for provider in "$@"; do
    if [ ! -f "$lib_dir/$provider" ]; then
      echo "ERROR: expected GPU provider $provider missing in $lib_dir" >&2
      missing=1
    fi
  done
  [ "$missing" -eq 0 ] || return 1

  # The ORT provider libs (providers_cuda/tensorrt) ship with an EMPTY rpath and
  # are dlopened by libonnxruntime at session-build time. The main binary's
  # DT_RUNPATH ($ORIGIN + native-libs) does NOT propagate to transitively
  # dlopened libraries, so on a host without system TensorRT/cuDNN the provider's
  # DT_NEEDED (libnvinfer.so.10, libcudnn.so.9, libcublas*, libcudart) fail to
  # resolve, the GPU EP silently soft-fails, and inference falls back to CPU
  # (~60x slower — 250 ms vs 4 ms/frame). Give each provider its own `$ORIGIN`
  # rpath so it finds the sibling vendored NVIDIA runtimes regardless of the
  # launch LD_LIBRARY_PATH. The NVIDIA wheel libs already carry $ORIGIN rpaths.
  if command -v patchelf >/dev/null 2>&1; then
    for provider in libonnxruntime_providers_cuda.so libonnxruntime_providers_tensorrt.so libonnxruntime_providers_shared.so; do
      [ -f "$lib_dir/$provider" ] || continue
      if [ -z "$(patchelf --print-rpath "$lib_dir/$provider" 2>/dev/null)" ]; then
        patchelf --set-rpath '$ORIGIN' "$lib_dir/$provider" \
          && echo "    rpath: set \$ORIGIN on $provider (self-resolve vendored NVIDIA deps)"
      fi
    done
  else
    echo ">>> WARNING: patchelf not found — GPU provider libs keep an empty rpath and may fall back to CPU unless launched with LD_LIBRARY_PATH=<lib-dynamic>. Install patchelf (setup.sh does)." >&2
  fi

  echo ">>> ONNX Runtime GPU sanity check:"
  echo "    runtime:   $main_so"
  echo "    providers: $(find "$lib_dir" -maxdepth 1 -name 'libonnxruntime_providers_*.so' -exec basename {} \; | sort | tr '\n' ' ')"
  if command -v ldd >/dev/null 2>&1; then
    if ldd "$main_so" | grep -q 'not found'; then
      echo ">>> WARNING: unresolved dependencies in $(basename "$main_so"):" >&2
      ldd "$main_so" | grep 'not found' >&2 || true
    else
      echo "    ldd: all DT_NEEDED dependencies of $(basename "$main_so") resolve on this host"
    fi
    # CUDA/TensorRT provider libs resolve against the CUDA runtime and
    # libnvinfer, which only exist on the GPU host — report, don't fail.
    for provider_so in "$lib_dir"/libonnxruntime_providers_{cuda,tensorrt}.so; do
      [ -f "$provider_so" ] || continue
      local unresolved
      # `|| true` guards pipefail: no 'not found' lines means grep exits 1.
      unresolved="$(ldd "$provider_so" 2>/dev/null | grep 'not found' | awk '{print $1}' | tr '\n' ' ' || true)"
      if [ -n "$unresolved" ]; then
        echo "    note: $(basename "$provider_so") needs on the GPU host: $unresolved"
      fi
    done
  fi
}

# Windows counterpart: the GPU package must have delivered the runtime and the
# three provider DLLs the CUDA/TensorRT EPs are loaded from.
sanity_check_gpu_windows() {
  local lib_dir="$NATIVE_ROOT/$PLATFORM/lib-dynamic" dll missing=0
  for dll in onnxruntime.dll onnxruntime_providers_shared.dll onnxruntime_providers_cuda.dll onnxruntime_providers_tensorrt.dll; do
    if [ ! -f "$lib_dir/$dll" ]; then
      echo "ERROR: expected $dll missing in $lib_dir" >&2
      missing=1
    fi
  done
  [ "$missing" -eq 0 ] || return 1
  echo ">>> ONNX Runtime GPU providers: $(cd "$lib_dir" && ls onnxruntime_providers_*.dll | tr '\n' ' ')"
}

# Removes stale runtime versions before copying the new one — otherwise after a
# version bump lib-dynamic holds two files (e.g. libonnxruntime.so.1.26.0 +
# .1.30.0) and the ort load-dynamic probe picks non-deterministically. A CPU
# runtime after a GPU one must not leave orphaned provider DLLs either.
clean_stale_runtime() {
  rm -f "$NATIVE_ROOT/$PLATFORM/lib-dynamic"/libonnxruntime*.so* \
        "$NATIVE_ROOT/$PLATFORM/lib-dynamic"/libonnxruntime*.dylib \
        "$NATIVE_ROOT/$PLATFORM/lib-dynamic"/onnxruntime.dll \
        "$NATIVE_ROOT/$PLATFORM/lib-dynamic"/onnxruntime_providers_*.dll 2>/dev/null || true
}

# ---------------------------------------------------------------------------
# Mode: source — shared runtime with CUDA + TensorRT EPs and native cubins for
# the requested SMs (default 103 = B300). Use when prebuilt PTX JIT startup
# cost matters; the prebuilt CUDA 13 package is otherwise equivalent.
# ---------------------------------------------------------------------------
if [ "$MODE" = "source" ]; then
  if [ "$PLATFORM" != "linux-x86_64" ]; then
    echo "ERROR: --from-source GPU build is implemented for linux-x86_64 only (got $PLATFORM)." >&2
    exit 1
  fi
  require_cmd cmake
  CUDA_HOME="${CUDA_HOME:-/usr/local/cuda}"
  if [ ! -d "$CUDA_HOME" ]; then
    echo "ERROR: CUDA_HOME=$CUDA_HOME does not exist. Install the CUDA 13.x toolkit (SM_103 needs CUDA >= 13.0)." >&2
    exit 1
  fi
  if [ -z "${TENSORRT_HOME:-}" ] || [ ! -d "$TENSORRT_HOME" ]; then
    echo "ERROR: TENSORRT_HOME must point at a TensorRT >= 10.13 install (SM_103 support starts there)." >&2
    exit 1
  fi
  CUDA_ARCHS="${ONNXRUNTIME_CUDA_ARCHS:-103}"

  SRC="$(repo_checkout onnxruntime https://github.com/microsoft/onnxruntime.git "$ONNXRUNTIME_REF")"
  BUILD="$NATIVE_CACHE/build/onnxruntime-$PLATFORM-source-gpu"
  reset_dir "$BUILD"
  echo ">>> Building ONNX Runtime $ONNXRUNTIME_REF from source (CUDA_ARCHS=$CUDA_ARCHS, CUDA_HOME=$CUDA_HOME, TENSORRT_HOME=$TENSORRT_HOME)"
  (
    cd "$SRC"
    ./build.sh \
      --config Release \
      --build_dir "$BUILD" \
      --parallel "$(platform_cpu_count)" \
      --skip_tests \
      --build_shared_lib \
      --use_cuda \
      --cuda_home "$CUDA_HOME" \
      --use_tensorrt \
      --tensorrt_home "$TENSORRT_HOME" \
      --compile_no_warning_as_error \
      --cmake_extra_defines "CMAKE_CUDA_ARCHITECTURES=$CUDA_ARCHS" onnxruntime_BUILD_UNIT_TESTS=OFF
  )

  mkdir -p "$NATIVE_ROOT/$PLATFORM/include/onnxruntime"
  # Source tree keeps public headers under include/onnxruntime/core/session/;
  # flatten them to match the prebuilt package layout consumers expect.
  copy_matching "$SRC/include/onnxruntime/core/session" "$NATIVE_ROOT/$PLATFORM/include/onnxruntime" -name '*.h'
  copy_matching "$SRC/include/onnxruntime/core/providers/tensorrt" "$NATIVE_ROOT/$PLATFORM/include/onnxruntime" -name '*.h'
  copy_matching "$SRC/include/onnxruntime/core/providers/cuda" "$NATIVE_ROOT/$PLATFORM/include/onnxruntime" -name '*.h'
  clean_stale_runtime
  copy_matching "$BUILD/Release" "$NATIVE_ROOT/$PLATFORM/lib-dynamic" -name 'libonnxruntime.so*' -o -name 'libonnxruntime_providers_*.so'
  link_runtime_sonames
  sanity_check_gpu_linux libonnxruntime_providers_shared.so libonnxruntime_providers_cuda.so libonnxruntime_providers_tensorrt.so
  append_manifest_library "$PLATFORM" "onnxruntime" "dynamic" "$ONNXRUNTIME_REF" \
    "Source build: CUDA+TensorRT EPs, native cubins for SM $CUDA_ARCHS."
  # A source build implies the CUDA 13 toolchain; the target host still needs
  # the TRT/cuDNN runtimes, so vendor them the same way as the prebuilt path.
  vendor_nvidia_runtimes
  exit 0
fi

# ---------------------------------------------------------------------------
# linux-aarch64 GPU — Microsoft ships no aarch64 GPU package, so a GPU host
# (nvidia-smi visible) takes the headers from the CPU package below and the
# runtime from the `onnxruntime-gpu` aarch64 wheel (provision_aarch64_gpu_ort).
# ONNXRUNTIME_GPU=0 keeps the CPU-only runtime of the CPU package.
# ---------------------------------------------------------------------------
AARCH64_GPU_WHEEL=0
if [ "$PLATFORM" = "linux-aarch64" ] && [ "${ONNXRUNTIME_GPU:-1}" = "1" ]; then
  if gpu_present; then
    AARCH64_GPU_WHEEL=1
  else
    echo ">>> No NVIDIA GPU detected on this aarch64 host — provisioning the CPU-only ONNX Runtime (set ONNXRUNTIME_GPU=0 to silence, or run on a GB10 box for the GPU stack)."
  fi
fi

# ---------------------------------------------------------------------------
# Mode: dynamic (default) — official prebuilt NuGet packages.
# ---------------------------------------------------------------------------
require_cmd curl
VERSION="${ONNXRUNTIME_REF#v}"
# The x64 GPU packages ship — next to the runtime — the providers_{shared,cuda,
# tensorrt} libs, so the `ort` crate (load-dynamic, ORT_DYLIB_PATH -> the
# runtime) can register the TensorRT/CUDA EPs. A system libonnxruntime usually
# has CUDA at best (or nothing). They are built against CUDA 13 / cuDNN 9 /
# TensorRT >= 10.13 (required for SM_103, B300); kernels ship as PTX so they
# also JIT on future SMs. When the runtime cannot load the TRT provider,
# detector code falls back to the CUDA EP gracefully.
# Force CPU-only with ONNXRUNTIME_GPU=0.
# macos-arm64: the osx-arm64 runtime has the CoreML EP built in (Metal/ANE) —
# no GPU variant exists or is needed.
case "$PLATFORM" in
  windows-*)
    if [ -z "${ONNXRUNTIME_GPU:-}" ]; then
      if gpu_present; then ONNXRUNTIME_GPU=1; else ONNXRUNTIME_GPU=0; fi
    fi
    ;;
  *) ONNXRUNTIME_GPU="${ONNXRUNTIME_GPU:-1}" ;;
esac
case "$PLATFORM" in
  linux-x86_64)   NUGET_RID="linux-x64" ;;
  linux-aarch64)  NUGET_RID="linux-arm64" ;;
  macos-arm64)    NUGET_RID="osx-arm64" ;;
  windows-x86_64) NUGET_RID="win-x64" ;;
  *) echo "No official ONNX Runtime package for $PLATFORM" >&2; exit 1 ;;
esac
GPU_PACKAGE=""
case "$PLATFORM" in
  linux-x86_64|windows-x86_64)
    if [ "$ONNXRUNTIME_GPU" = "1" ]; then
      CUDA_MAJOR="$(detect_cuda_major)"
      case "$CUDA_MAJOR" in
        13) ;;
        12)
          if [ "${ONNXRUNTIME_CUDA:-auto}" = "auto" ]; then CUDA_SOURCE="the driver (nvidia-smi) reports CUDA 12"; else CUDA_SOURCE="ONNXRUNTIME_CUDA=12"; fi
          echo "ERROR: ONNX Runtime $VERSION has no CUDA 12 build to download ($CUDA_SOURCE)." >&2
          echo "       The CUDA 12 runtime only existed as a GitHub release archive, and Microsoft took the" >&2
          echo "       microsoft/onnxruntime repository off GitHub; the NuGet GPU packages are CUDA 13 only." >&2
          echo "       Upgrade to a CUDA 13 capable driver (R580+), or set ONNXRUNTIME_GPU=0 for the CPU runtime." >&2
          exit 1
          ;;
        *)
          echo "ERROR: unsupported ONNXRUNTIME_CUDA / driver CUDA version '$CUDA_MAJOR' (the GPU runtime needs CUDA 13; ONNXRUNTIME_GPU=0 takes the CPU runtime)." >&2
          exit 1
          ;;
      esac
      case "$PLATFORM" in
        linux-*) GPU_PACKAGE="Microsoft.ML.OnnxRuntime.Gpu.Linux"; GPU_CHECKSUM_KEY="ONNXRUNTIME_NUGET_SHA256_GPU_LINUX" ;;
        *)       GPU_PACKAGE="Microsoft.ML.OnnxRuntime.Gpu.Windows"; GPU_CHECKSUM_KEY="ONNXRUNTIME_NUGET_SHA256_GPU_WINDOWS" ;;
      esac
      echo ">>> ONNX Runtime GPU package: $GPU_PACKAGE $VERSION (CUDA 13)"
    fi
    ;;
esac

mkdir -p "$NATIVE_CACHE/downloads"
LIB_DIR="$NATIVE_ROOT/$PLATFORM/lib-dynamic"
INCLUDE_DIR="$NATIVE_ROOT/$PLATFORM/include/onnxruntime"
# The CPU package is the only one with headers, so it is fetched for every
# variant. Headers are replaced as a set: a previous version's extra header
# must not survive next to the new ones.
CPU_NUPKG="$(fetch_ort_nuget Microsoft.ML.OnnxRuntime ONNXRUNTIME_NUGET_SHA256_CPU)"
reset_dir "$INCLUDE_DIR"
echo ">>> ONNX Runtime $VERSION headers:"
extract_zip_members "$(native_path "$CPU_NUPKG")" '^build/native/include/[^/]+$' "$(native_path "$INCLUDE_DIR")" 644

if [ "$AARCH64_GPU_WHEEL" = "1" ]; then
  provision_aarch64_gpu_ort
  # The CUDA 13 sbsa toolkit lives at /usr/local/cuda (ldconfig) on GB10, so
  # its runtime libs are not vendored unless asked for.
  TENTAFLOW_SKIP_TENSORRT_VENDOR=1
  : "${TENTAFLOW_SKIP_CUDA_VENDOR:=1}"
  export TENTAFLOW_SKIP_TENSORRT_VENDOR TENTAFLOW_SKIP_CUDA_VENDOR
  vendor_nvidia_runtimes
  exit 0
fi

if [ -n "$GPU_PACKAGE" ]; then
  RUNTIME_NUPKG="$(fetch_ort_nuget "$GPU_PACKAGE" "$GPU_CHECKSUM_KEY")"
else
  RUNTIME_NUPKG="$CPU_NUPKG"
fi
clean_stale_runtime
# GPU packages add the TensorRT/CUDA providers — the pattern catches them
# together with the main runtime. Import libraries (.lib) are not needed: on
# Windows `ort` loads the DLL and sherpa-onnx links its own static runtime.
echo ">>> ONNX Runtime $VERSION runtime ($NUGET_RID, ${GPU_PACKAGE:-Microsoft.ML.OnnxRuntime}):"
extract_zip_members "$(native_path "$RUNTIME_NUPKG")" \
  "^runtimes/$NUGET_RID/native/(libonnxruntime[^/]*\\.(so|dylib)|onnxruntime(_providers_[^/]*)?\\.dll)\$" \
  "$(native_path "$LIB_DIR")"
# NuGet names the runtime without its version; the release staging and the
# stale-version checks match the versioned file, the links point at it.
case "$PLATFORM" in
  linux-*)
    mv -f "$LIB_DIR/libonnxruntime.so" "$LIB_DIR/libonnxruntime.so.$VERSION"
    link_runtime_sonames
    ;;
  macos-*)
    mv -f "$LIB_DIR/libonnxruntime.dylib" "$LIB_DIR/libonnxruntime.$VERSION.dylib"
    link_runtime_sonames
    ;;
esac

ORT_NOTE="Official NuGet package Microsoft.ML.OnnxRuntime ($NUGET_RID)."
if [ -n "$GPU_PACKAGE" ]; then
  case "$PLATFORM" in
    windows-*) sanity_check_gpu_windows ;;
    *) sanity_check_gpu_linux libonnxruntime_providers_shared.so libonnxruntime_providers_cuda.so libonnxruntime_providers_tensorrt.so ;;
  esac
  ORT_NOTE="GPU runtime from NuGet $GPU_PACKAGE (CUDA 13, TensorRT+CUDA providers); ONNXRUNTIME_GPU=0 -> CPU-only, --from-source builds native SM cubins."
fi
append_manifest_library "$PLATFORM" "onnxruntime" "dynamic" "$ONNXRUNTIME_REF" "$ORT_NOTE"

if [ -n "$GPU_PACKAGE" ]; then
  vendor_nvidia_runtimes
fi
