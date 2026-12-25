#!/bin/sh
# =============================================================================
# File:        install.sh
# Description: Installs TentaFlow from GitHub Releases on Linux and macOS.
#
# Usage:
#   curl -fsSL https://raw.githubusercontent.com/Slyb00ts/TentaFlow/main/scripts/install/install.sh | sh
#
# The bootstrap URL points at the repository, not at a release asset: a tag with
# an -alpha/-beta/-rc suffix is published as a pre-release, and GitHub's
# `releases/latest` skips those - the installer would fetch itself from a stale
# release, or fail outright on a repository that has only pre-releases.
#
# Layout (Linux; macOS uses /usr/local/{tentaflow,etc,var} and launchd):
#   /opt/tentaflow/versions/<ver>   binaries + our shared libraries
#   /opt/tentaflow/current          symlink to the live version (atomic swap)
#   /usr/local/bin/tentaflow        symlink into PATH
#   /etc/tentaflow/config.toml      configuration, never overwritten on update
#   /etc/tentaflow/install-receipt.json  what was installed and how
#   /var/lib/tentaflow              TENTAFLOW_HOME: data, TLS identity, SQLite
#
# Environment overrides:
#   TENTAFLOW_EDITION=full|slim      skip the interactive question
#   TENTAFLOW_VARIANT=vulkan|cuda12|cuda13   GPU backend for the full edition
#   TENTAFLOW_VERSION=v0.1.0         install a specific version
#   TENTAFLOW_BIND=0.0.0.0:8090      listen address (default 0.0.0.0:8090)
#   TENTAFLOW_PREFIX=/opt/tentaflow  install prefix
#   TENTAFLOW_ASSET_FILE=/path.tgz   install a local archive (CI / offline)
#   TENTAFLOW_USER_INSTALL=1         no sudo, everything under $HOME
#   TENTAFLOW_NO_AUTOSTART=1         do not register or start the service
#   TENTAFLOW_WITH_DOCKER=1          install Docker Engine if missing
#   TENTAFLOW_SKIP_DEPS=1            install no system packages
# =============================================================================
set -eu

REPO="Slyb00ts/TentaFlow"
VERSION="${TENTAFLOW_VERSION:-latest}"
EDITION="${TENTAFLOW_EDITION:-}"
# vulkan | cuda12 | cuda13 | metal | none - decides WHICH archive is fetched.
VARIANT="${TENTAFLOW_VARIANT:-}"
# `explicit` protects a user's own choice from the CUDA-runtime fallback.
VARIANT_SOURCE=auto
BIND="${TENTAFLOW_BIND:-0.0.0.0:8090}"
USER_INSTALL="${TENTAFLOW_USER_INSTALL:-0}"
NO_AUTOSTART="${TENTAFLOW_NO_AUTOSTART:-0}"
WITH_DOCKER="${TENTAFLOW_WITH_DOCKER:-0}"
SKIP_DEPS="${TENTAFLOW_SKIP_DEPS:-0}"
ASSET_FILE="${TENTAFLOW_ASSET_FILE:-}"
SERVICE_USER="tentaflow"

if [ -t 1 ] && [ "${NO_COLOR:-0}" = "0" ]; then
  C_BOLD="$(printf '\033[1m')"; C_DIM="$(printf '\033[2m')"
  C_RED="$(printf '\033[0;31m')"; C_GREEN="$(printf '\033[0;32m')"
  C_YELLOW="$(printf '\033[0;33m')"; C_BLUE="$(printf '\033[0;34m')"
  C_RESET="$(printf '\033[0m')"
else
  C_BOLD=""; C_DIM=""; C_RED=""; C_GREEN=""; C_YELLOW=""; C_BLUE=""; C_RESET=""
fi
log()  { printf "%s==>%s %s\n" "$C_BLUE" "$C_RESET" "$*"; }
ok()   { printf "%s  ok%s %s\n" "$C_GREEN" "$C_RESET" "$*"; }
warn() { printf "%s  !!%s %s\n" "$C_YELLOW" "$C_RESET" "$*" >&2; }
die()  { printf "%s  xx%s %s\n" "$C_RED" "$C_RESET" "$*" >&2; exit 1; }

# The target triple decides which release asset is downloaded, so an
# unsupported combination has to fail HERE rather than after a 160 MB download
# of an archive whose binary cannot run.
case "$(uname -s)/$(uname -m)" in
  Linux/x86_64)   OS=linux; TARGET="x86_64-unknown-linux-gnu" ;;
  Linux/aarch64)  OS=linux; TARGET="aarch64-unknown-linux-gnu" ;;
  Darwin/arm64)   OS=macos; TARGET="aarch64-apple-darwin" ;;
  Darwin/x86_64)  die "No build for Intel Macs yet - only Apple Silicon is built." ;;
  *) die "Unsupported platform: $(uname -s) $(uname -m)." ;;
esac
# macOS has no /etc or /var/lib for third-party software and no system-wide
# service account convention worth inventing here: the daemon runs as the
# installing user, which is what a single-user machine actually wants.
if [ "$USER_INSTALL" = "1" ]; then
  PREFIX="${TENTAFLOW_PREFIX:-$HOME/.local/share/tentaflow}"
  CONFIG_DIR="$HOME/.config/tentaflow"
  DATA_DIR="$HOME/.local/share/tentaflow/data"
  BIN_DIR="$HOME/.local/bin"
  SUDO=""
  SERVICE_SCOPE="user"
  SERVICE_USER="$(id -un)"
elif [ "$OS" = "macos" ]; then
  PREFIX="${TENTAFLOW_PREFIX:-/usr/local/tentaflow}"
  CONFIG_DIR="/usr/local/etc/tentaflow"
  DATA_DIR="/usr/local/var/tentaflow"
  BIN_DIR="/usr/local/bin"
  SERVICE_SCOPE="system"
  SERVICE_USER="${SUDO_USER:-$(id -un)}"
  if [ "$(id -u)" -eq 0 ]; then SUDO=""; else SUDO="sudo"; fi
else
  PREFIX="${TENTAFLOW_PREFIX:-/opt/tentaflow}"
  CONFIG_DIR="/etc/tentaflow"
  DATA_DIR="/var/lib/tentaflow"
  BIN_DIR="/usr/local/bin"
  SERVICE_SCOPE="system"
  if [ "$(id -u)" -eq 0 ]; then SUDO=""; else SUDO="sudo"; fi
fi
CONFIG="$CONFIG_DIR/config.toml"
RECEIPT="$CONFIG_DIR/install-receipt.json"


# =============================================================================
# Package manager
# =============================================================================
detect_pm() {
  if [ "$OS" = "macos" ]; then
    command -v brew >/dev/null 2>&1 && PM=brew || PM=none
    return
  fi
  for pm in apt-get dnf pacman zypper; do
    if command -v "$pm" >/dev/null 2>&1; then
      case "$pm" in
        apt-get) PM=apt ;; *) PM="$pm" ;;
      esac
      return
    fi
  done
  PM=unknown
}

pm_install() {
  [ "$SKIP_DEPS" = "1" ] && { warn "TENTAFLOW_SKIP_DEPS=1 - skipping: $*"; return 0; }
  case "$PM" in
    apt)
      $SUDO env DEBIAN_FRONTEND=noninteractive apt-get update -qq
      $SUDO env DEBIAN_FRONTEND=noninteractive apt-get install -y -qq "$@" ;;
    dnf)    $SUDO dnf install -y --quiet "$@" ;;
    pacman) $SUDO pacman -Sy --noconfirm --needed "$@" ;;
    zypper) $SUDO zypper --non-interactive install "$@" ;;
    # brew refuses to run as root, so a sudo'd install still installs formulae
    # as the invoking user.
    brew)   if [ "$(id -u)" -eq 0 ] && [ -n "${SUDO_USER:-}" ]; then
              sudo -u "$SUDO_USER" brew install "$@"
            else
              brew install "$@"
            fi ;;
    none)   warn "No Homebrew - install it (https://brew.sh) or add these by hand: $*"; return 1 ;;
    *)      warn "Unknown package manager - install these by hand: $*"; return 1 ;;
  esac
}

# =============================================================================
# Portability floor
# =============================================================================
# The release is linked on Ubuntu 22.04, so the glibc and libstdc++ it was built
# against are the floor for every machine that installs it. Checking here turns
# an unrunnable binary ("version `GLIBCXX_3.4.30' not found" on the first start,
# long after the service was enabled) into a refusal that names the reason.
MIN_GLIBC=2.35
MIN_GLIBCXX=3.4.30
MIN_MACOS=15.0

version_ge() { [ "$(printf '%s\n%s\n' "$2" "$1" | sort -V | head -1)" = "$2" ]; }

check_libc_floor() {
  if [ "$OS" = "macos" ]; then
    # 15.0, not 14: KokoroBridge and the vendored MisakiSwift declare
    # .macOS(.v15), so the dylibs we ship refuse to load below it and the MLX
    # engines - the whole point of the macOS edition - would be missing.
    macver=$(sw_vers -productVersion 2>/dev/null || echo "")
    case "$macver" in
      [0-9]*) version_ge "$macver" "$MIN_MACOS" \
                || die "This Mac runs macOS $macver; the package needs $MIN_MACOS or newer." ;;
      *) warn "Could not read the macOS version - skipping the compatibility check." ;;
    esac
    ok "Compatible: macOS $macver"
    return 0
  fi
  glibc=$(ldd --version 2>/dev/null | head -1 | awk '{print $NF}')
  case "$glibc" in
    [0-9]*) ;;
    *) warn "Could not read the glibc version - skipping the compatibility check."; return 0 ;;
  esac
  version_ge "$glibc" "$MIN_GLIBC" || die \
"This system has glibc $glibc; the package is built against glibc >= $MIN_GLIBC.
   Supported: Ubuntu 22.04+, Debian 12+, Fedora 38+, RHEL 10+, Arch/CachyOS.
   Older ones (RHEL 9, Debian 11, Ubuntu 20.04) have to build from source."

  # libstdc++ ships its ABI versions as symbols in the .so; the newest GLIBCXX_*
  # it defines is what the binary can demand.
  libcxx=$(ldconfig -p 2>/dev/null | awk '/libstdc\+\+\.so\.6/ {print $NF; exit}')
  [ -n "$libcxx" ] && [ -r "$libcxx" ] || {
    warn "libstdc++.so.6 not found - skipping the C++ ABI check."
    return 0
  }
  # grep -ao, not strings: binutils is not installed everywhere, grep is.
  have=$(grep -ao 'GLIBCXX_[0-9][0-9.]*' "$libcxx" 2>/dev/null \
    | sed 's/^GLIBCXX_//; s/\.$//' | sort -V | tail -1)
  [ -n "$have" ] || { warn "Could not read GLIBCXX from $libcxx - skipping."; return 0; }
  version_ge "$have" "$MIN_GLIBCXX" || die \
"This system has libstdc++ with GLIBCXX_$have; the package needs GLIBCXX_$MIN_GLIBCXX.
   Install a newer libstdc++ (gcc >= 12) or build TentaFlow from source."
  ok "ABI compatible: glibc $glibc, GLIBCXX_$have"
}

# =============================================================================
# Which edition
# =============================================================================
# Hardware detection PROPOSES; the user decides. Reading the GPU is not enough:
# an integrated GB10 on a DGX Spark is a real CUDA target and a Strix Halo is a
# real Vulkan one, while the integrated chip in a thin laptop is neither - and
# unified memory means VRAM size does not separate them either.
# Which CUDA line a card needs. CUDA 13 dropped everything below sm_75 and is
# the only one that knows sm_103 (B300) and sm_121 (GB10 / DGX Spark); 12.8
# still serves Turing through consumer Blackwell. The driver decides too: a
# 13.x runtime refuses to load under a driver older than 580.
cuda_variant_for_gpu() {
  cc=$(nvidia-smi --query-gpu=compute_cap --format=csv,noheader 2>/dev/null | head -1 | tr -d ' .')
  drv=$(nvidia-smi --query-gpu=driver_version --format=csv,noheader 2>/dev/null | head -1 | cut -d. -f1)
  [ -n "$cc" ] || { echo ""; return; }
  # Blackwell Ultra (103) and GB10 (121) exist only in the 13.x line.
  if [ "$cc" -ge 103 ] 2>/dev/null && [ "$cc" -ne 120 ] 2>/dev/null; then
    echo "cuda13"; return
  fi
  if [ -n "$drv" ] && [ "$drv" -ge 580 ] 2>/dev/null && [ "$cc" -ge 75 ] 2>/dev/null; then
    echo "cuda13"; return
  fi
  if [ "$cc" -ge 50 ] 2>/dev/null; then echo "cuda12"; return; fi
  echo ""
}

detect_edition() {
  if [ "$OS" = "macos" ]; then
    # Every Apple Silicon Mac has a usable GPU and the Metal/MLX engines are
    # part of the full edition, so the proposal is full regardless of model.
    GPU_DESC="Apple Silicon: $(sysctl -n machdep.cpu.brand_string 2>/dev/null || echo 'GPU Metal')"
    PROPOSED=full
    PROPOSED_VARIANT=metal
    return
  fi
  if command -v nvidia-smi >/dev/null 2>&1 && nvidia-smi -L >/dev/null 2>&1; then
    GPU_DESC="NVIDIA: $(nvidia-smi -L 2>/dev/null | head -1)"
    PROPOSED=full
    PROPOSED_VARIANT="$(cuda_variant_for_gpu)"
    [ -n "$PROPOSED_VARIANT" ] || PROPOSED_VARIANT=vulkan
  elif [ -e /sys/class/drm/card0 ]; then
    GPU_DESC="GPU present (AMD/Intel - Vulkan path)"
    PROPOSED=full
    PROPOSED_VARIANT=vulkan
  else
    GPU_DESC="no GPU"
    PROPOSED=slim
    PROPOSED_VARIANT=none
  fi
}

choose_edition() {
  case "$EDITION" in
    full|slim|"") ;;
    *) die "Nieznana edycja '$EDITION'. Ustaw TENTAFLOW_EDITION=full lub slim." ;;
  esac
  if [ "$OS" = "macos" ] && [ "$EDITION" = "slim" ]; then
    die "macOS obsługuje wyłącznie edycję full (Metal/MLX); pakiet slim nie jest dostępny."
  fi
  detect_edition
  if [ -n "$EDITION" ]; then
    ok "Edycja wskazana przez TENTAFLOW_EDITION: $EDITION"
    return
  fi

  # Przy curl | sh stdin zawiera skrypt, a wybór odczytujemy z terminala użytkownika.
  if ! ( : <>/dev/tty ) 2>/dev/null; then
    die "Brak terminala do wyboru edycji. Ustaw jawnie TENTAFLOW_EDITION=full lub slim (macOS: tylko full). Instalacja przerwana."
  fi
  {
    printf '\n  Wykryto: %s\n\n' "$GPU_DESC"
    if [ "$OS" = "macos" ]; then
      printf '  full  - lokalne silniki Metal/MLX, gateway i dashboard.\n'
      printf '  macOS obsługuje wyłącznie full; pakiet slim nie jest dostępny.\n\n'
    else
      printf '  full  - llama.cpp, whisper, vision, TTS i lokalne silniki.\n'
      printf '  slim  - gateway, mesh, flows i dashboard, bez lokalnych silników.\n'
      printf '          Zachowuje dostawców chmurowych i kontenery narzędziowe.\n\n'
      printf '  Propozycja sprzętowa: %s (wariant: %s). Wybór należy do Ciebie.\n' "$PROPOSED" "$PROPOSED_VARIANT"
    fi
    while :; do
      if [ "$OS" = "macos" ]; then
        printf '  Aby potwierdzić instalację, wpisz full: '
      else
        printf '  Wpisz full lub slim (wybór wymagany): '
      fi
      if ! IFS= read -r answer; then
        die "Nie odczytano wyboru edycji. Instalacja przerwana."
      fi
      [ -n "$answer" ] && break
      printf '  Wybór edycji jest wymagany; pusty Enter nie uruchamia instalacji.\n'
    done
  } </dev/tty >/dev/tty

  case "$answer" in
    full|slim) EDITION="$answer" ;;
    *) die "Nieznana edycja '$answer' (dozwolone: full, slim). Instalacja przerwana." ;;
  esac
  if [ "$OS" = "macos" ] && [ "$EDITION" = "slim" ]; then
    die "macOS obsługuje wyłącznie edycję full (Metal/MLX); pakiet slim nie jest dostępny."
  fi
  ok "Wybrana edycja: $EDITION"
}

# The archive to fetch. slim has one build per architecture; full has one per
# GPU backend, and picking the wrong one gives a binary that either cannot start
# (CUDA without the driver) or leaves the GPU idle (Vulkan on an NVIDIA rig).
choose_variant() {
  if [ "$EDITION" = "slim" ]; then VARIANT=none; return; fi
  if [ -n "$VARIANT" ]; then
    VARIANT_SOURCE=explicit
    ok "Variant from TENTAFLOW_VARIANT: $VARIANT"
    return
  fi
  VARIANT_SOURCE=auto
  VARIANT="$PROPOSED_VARIANT"
  [ "$VARIANT" = "none" ] && VARIANT=vulkan
  case "$VARIANT" in
    vulkan|cuda12|cuda13|metal) ok "Variant: $VARIANT" ;;
    *) die "Unknown variant '$VARIANT' (allowed: vulkan, cuda12, cuda13, metal)" ;;
  esac
}

# A CUDA build links libcudart and libcublas; without them the service starts
# and dies immediately. Checking here turns that into a message with a fix.
check_cuda_runtime() {
  case "$VARIANT" in cuda*) ;; *) return 0 ;; esac
  command -v nvidia-smi >/dev/null 2>&1 || \
    warn "No nvidia-smi - the $VARIANT variant needs the NVIDIA driver."
  missing=""
  for lib in libcudart.so libcublas.so; do
    ldconfig -p 2>/dev/null | grep -q "$lib" || missing="$missing $lib"
  done
  [ -z "$missing" ] && { ok "CUDA runtime present"; return 0; }
  case "$VARIANT" in
    cuda12) pkg="cuda-runtime-12-8" ;;
    cuda13) pkg="cuda-runtime-13-2" ;;
  esac
  warn "Missing CUDA runtime libraries:$missing"
  # The driver supplies libcuda, not libcudart, so a card with no toolkit lands
  # here routinely. ldconfig is the right oracle: the service starts with a
  # clean environment and no rpath into /usr/local/cuda, so what the cache does
  # not list the loader will not find either.
  if [ "$VARIANT_SOURCE" = "explicit" ]; then
    warn "Install them from NVIDIA's repository (package $pkg), or choose the"
    warn "vulkan variant instead: TENTAFLOW_VARIANT=vulkan."
    return 0
  fi
  warn "Falling back to vulkan, which runs on the NVIDIA driver alone. For the"
  warn "CUDA build install $pkg, then re-run with TENTAFLOW_VARIANT=$VARIANT."
  VARIANT=vulkan
}

# =============================================================================
# Runtime dependencies
# =============================================================================
install_runtime_deps() {
  [ "$SKIP_DEPS" = "1" ] && { warn "Skipping system dependencies."; return; }

  command -v curl >/dev/null 2>&1 || pm_install curl || die "curl is missing."
  command -v tar  >/dev/null 2>&1 || pm_install tar  || die "tar is missing."

  if [ "$EDITION" = "full" ]; then
    # GStreamer needs its PLUGINS, not just the core library: the camera
    # pipeline builds elements from base/good/bad. libvulkan1 is the loader the
    # binary links against (libvulkan.so.1 in NEEDED).
    log "Installing runtime libraries (GStreamer + plugins, Vulkan loader)"
    case "$PM" in
      apt) pm_install libgstreamer1.0-0 gstreamer1.0-plugins-base \
             gstreamer1.0-plugins-good gstreamer1.0-plugins-bad \
             gstreamer1.0-libav libvulkan1 libgomp1 || warn "Some packages failed to install." ;;
      dnf) pm_install gstreamer1 gstreamer1-plugins-base gstreamer1-plugins-good \
             gstreamer1-plugins-bad-free vulkan-loader libgomp || warn "Some packages failed to install." ;;
      pacman) pm_install gstreamer gst-plugins-base gst-plugins-good gst-plugins-bad \
             vulkan-icd-loader || warn "Some packages failed to install." ;;
      zypper) pm_install gstreamer gstreamer-plugins-base gstreamer-plugins-good \
             libvulkan1 || warn "Some packages failed to install." ;;
      # macOS needs no Vulkan loader (inference is Metal/MLX) - only GStreamer,
      # which the camera pipeline links against.
      brew) pm_install gstreamer || warn "Installing GStreamer through brew failed." ;;
      none) warn "No Homebrew - install GStreamer by hand (brew install gstreamer)." ;;
      *) warn "Unknown package manager - install GStreamer with its plugins and the Vulkan loader by hand." ;;
    esac
  fi

  if ! command -v docker >/dev/null 2>&1; then
    if [ "$WITH_DOCKER" = "1" ] && [ "$OS" = "macos" ]; then
      # Docker Desktop is a GUI app with a licence to accept; get.docker.com is
      # Linux-only and installing a cask silently is not our call.
      warn "On macOS install Docker Desktop by hand: https://docker.com/products/docker-desktop"
    elif [ "$WITH_DOCKER" = "1" ]; then
      log "Installing Docker Engine"
      curl -fsSL https://get.docker.com | $SUDO sh || warn "Installing Docker failed."
      $SUDO systemctl enable --now docker 2>/dev/null || true
    else
      warn "Docker is not installed - container engines will be unavailable."
      warn "The installer does NOT add it without consent: re-run with TENTAFLOW_WITH_DOCKER=1."
    fi
  fi
}

# =============================================================================
# Download
# =============================================================================
resolve_version() {
  [ "$VERSION" != "latest" ] && return
  log "Resolving the newest version"
  # /releases, not /releases/latest: the latter hides pre-releases, and every
  # tag so far carries an -alpha suffix.
  VERSION=$(curl -fsSL "https://api.github.com/repos/$REPO/releases?per_page=10" \
    | grep -m1 '"tag_name"' | sed 's/.*"\(v[^"]*\)".*/\1/')
  [ -n "$VERSION" ] || die "Could not resolve a version from the GitHub API (60 requests/h per IP?)."
  ok "Version: $VERSION"
}

verify_sha256() {
  archive="$1"; sumfile="$2"
  if command -v sha256sum >/dev/null 2>&1; then
    ( cd "$(dirname "$archive")" && sha256sum -c "$(basename "$sumfile")" >/dev/null ) \
      || die "Checksum mismatch - aborting."
  elif command -v shasum >/dev/null 2>&1; then
    ( cd "$(dirname "$archive")" && shasum -a 256 -c "$(basename "$sumfile")" >/dev/null ) \
      || die "Checksum mismatch - aborting."
  else
    # Silently skipping verification in a `curl | sh` installer is how a
    # tampered archive gets installed, so this is fatal rather than a warning.
    die "Neither sha256sum nor shasum - cannot verify the archive."
  fi
  ok "Checksum OK"
}

download_archive() {
  TMP=$(mktemp -d)
  trap 'rm -rf "$TMP"' EXIT
  ARCHIVE="$TMP/tentaflow.tar.gz"

  if [ -n "$ASSET_FILE" ]; then
    log "Using a local archive: $ASSET_FILE"
    cp "$ASSET_FILE" "$ARCHIVE"
    [ -f "$ASSET_FILE.sha256" ] && cp "$ASSET_FILE.sha256" "$ARCHIVE.sha256"
  else
    resolve_version
    if [ "$EDITION" = "slim" ]; then
      name="tentaflow-${VERSION}-${TARGET}-slim.tar.gz"
    else
      name="tentaflow-${VERSION}-${TARGET}-full-${VARIANT}.tar.gz"
    fi
    url="https://github.com/$REPO/releases/download/$VERSION/$name"
    log "Downloading $name"
    curl -fL --progress-bar "$url" -o "$ARCHIVE" || die "Download failed: $url"
    curl -fsSL "$url.sha256" -o "$ARCHIVE.sha256" || die "No .sha256 file for $name."
  fi

  # A checksum file names the archive it was made from, which is never the
  # temp name we just wrote - rewrite the name, keep the digest.
  if [ -f "$ARCHIVE.sha256" ]; then
    digest=$(awk '{print $1; exit}' "$ARCHIVE.sha256")
    printf '%s  %s\n' "$digest" "$(basename "$ARCHIVE")" > "$ARCHIVE.sha256"
  fi
  [ -f "$ARCHIVE.sha256" ] || die "The archive has no checksum."
  verify_sha256 "$ARCHIVE" "$ARCHIVE.sha256"
}

# =============================================================================
# Install
# =============================================================================
install_files() {
  log "Unpacking"
  tar -xzf "$ARCHIVE" -C "$TMP"
  inner=$(find "$TMP" -maxdepth 1 -type d -name 'tentaflow-*' | head -1)
  [ -n "$inner" ] || die "The archive has an unexpected structure."

  # The version comes from the binary itself, so a local archive (CI, offline)
  # lands in a correctly named directory without trusting the file name.
  ver=$("$inner/tentaflow" --version 2>/dev/null | awk '{print $2}')
  [ -n "$ver" ] || die "Cannot read the version from the binary."
  VERSION_DIR="$PREFIX/versions/$ver"

  $SUDO mkdir -p "$PREFIX/versions" "$CONFIG_DIR" "$DATA_DIR" "$BIN_DIR"
  $SUDO rm -rf "$VERSION_DIR"
  $SUDO cp -r "$inner" "$VERSION_DIR"
  # On disk before `current` names it: a power cut must not leave half of it.
  sync

  # Atomic swap: rename over the symlink, never unlink-then-link, so a reader
  # never sees a missing `current`.
  $SUDO ln -sfn "$VERSION_DIR" "$PREFIX/current.new"
  $SUDO mv -T "$PREFIX/current.new" "$PREFIX/current"
  $SUDO ln -sfn "$PREFIX/current/tentaflow" "$BIN_DIR/tentaflow"
  ok "Installed $ver in $VERSION_DIR"
  INSTALLED_VERSION="$ver"
}

write_config() {
  if [ -f "$CONFIG" ]; then
    ok "Zachowuję istniejącą konfigurację: $CONFIG"
    warn "TENTAFLOW_BIND nie zmienia istniejącego pliku. Dostęp LAN wymaga [protocols.openai_api] bind = \"0.0.0.0:8090\" (lub adresu LAN i wybranego portu), a następnie restartu usługi."
    return
  fi
  log "Zapis konfiguracji ($BIND, mesh włączony domyślnie)"
  # The binary owns the config schema; composing TOML here would duplicate it
  # and drift on the first change.
  $SUDO "$PREFIX/current/tentaflow" init-config --output "$CONFIG" --bind "$BIND"
}

write_receipt() {
  # `tentaflow update` builds the next download from these two fields, so they
  # must say what was installed, not what the hardware looked like.
  variant="$VARIANT"
  $SUDO sh -c "cat > '$RECEIPT'" <<EOF
{
  "version": "$INSTALLED_VERSION",
  "edition": "$EDITION",
  "variant": "$variant",
  "target": "$TARGET",
  "prefix": "$PREFIX",
  "config": "$CONFIG",
  "home": "$DATA_DIR",
  "service_scope": "$SERVICE_SCOPE"
}
EOF
  ok "Receipt: $RECEIPT"
}

create_service_user() {
  [ "$USER_INSTALL" = "1" ] && return
  if [ "$OS" = "macos" ]; then
    # No service account is created: the daemon runs as the installing user
    # (SERVICE_USER), so the data directory simply has to belong to them.
    $SUDO chown -R "$SERVICE_USER" "$DATA_DIR" "$CONFIG_DIR" 2>/dev/null || true
    return
  fi
  if ! id "$SERVICE_USER" >/dev/null 2>&1; then
    log "Creating the system user $SERVICE_USER"
    $SUDO useradd --system --home-dir "$DATA_DIR" --shell /usr/sbin/nologin "$SERVICE_USER" \
      || $SUDO useradd --system --home-dir "$DATA_DIR" --shell /sbin/nologin "$SERVICE_USER" \
      || warn "Could not create the user - the service would run as root."
  fi
  for grp in docker video render; do
    getent group "$grp" >/dev/null 2>&1 && $SUDO usermod -aG "$grp" "$SERVICE_USER" 2>/dev/null || true
  done
  $SUDO chown -R "$SERVICE_USER:$SERVICE_USER" "$DATA_DIR" "$CONFIG_DIR" 2>/dev/null || true
}

# launchd, not systemd: on macOS a LaunchAgent waits for a login, so a server
# that must come up with the machine is a LaunchDaemon. The per-user install
# keeps an agent, which is exactly what its scope means.
register_launchd() {
  template="$PREFIX/current/ai.tentaflow.plist.in"
  [ -f "$template" ] || die "No launchd template in the archive: $template"

  if [ "$SERVICE_SCOPE" = "user" ]; then
    plist="$HOME/Library/LaunchAgents/ai.tentaflow.plist"
    logdir="$HOME/Library/Logs/TentaFlow"
    domain="gui/$(id -u)"
    userblock=""
    mkdir -p "$(dirname "$plist")" "$logdir"
  else
    plist="/Library/LaunchDaemons/ai.tentaflow.plist"
    logdir="/usr/local/var/log/tentaflow"
    domain="system"
    userblock="  <key>UserName</key><string>$SERVICE_USER</string>"
    $SUDO mkdir -p "$(dirname "$plist")" "$logdir"
    $SUDO chown "$SERVICE_USER" "$logdir" 2>/dev/null || true
  fi

  body=$(sed -e "s|@PREFIX@|$PREFIX|g" -e "s|@CONFIG@|$CONFIG|g" \
             -e "s|@HOME@|$DATA_DIR|g" -e "s|@LOGDIR@|$logdir|g" \
             -e "s|@USERNAME@|$userblock|g" "$template")

  # bootout first: bootstrap over a loaded service fails with "service already
  # loaded", which would leave a reinstall running the OLD binary.
  if [ "$SERVICE_SCOPE" = "user" ]; then
    launchctl bootout "$domain/ai.tentaflow" 2>/dev/null || true
    printf '%s\n' "$body" > "$plist"
    launchctl bootstrap "$domain" "$plist" || die "launchctl bootstrap failed."
  else
    $SUDO launchctl bootout "$domain/ai.tentaflow" 2>/dev/null || true
    printf '%s\n' "$body" | $SUDO tee "$plist" >/dev/null
    $SUDO chmod 644 "$plist"
    $SUDO chown root:wheel "$plist"
    $SUDO launchctl bootstrap "$domain" "$plist" || die "launchctl bootstrap failed."
  fi
  ok "Service registered (launchd, $SERVICE_SCOPE)"
}

register_service() {
  [ "$NO_AUTOSTART" = "1" ] && { warn "Skipping service registration (TENTAFLOW_NO_AUTOSTART=1)."; return; }
  if [ "$OS" = "macos" ]; then
    register_launchd
    return
  fi
  command -v systemctl >/dev/null 2>&1 || { warn "No systemd - start it by hand: tentaflow"; return; }

  template="$PREFIX/current/tentaflow.service.in"
  [ -f "$template" ] || die "No unit template in the archive: $template"

  unit_body=$(sed -e "s|@PREFIX@|$PREFIX|g" -e "s|@HOME@|$DATA_DIR|g" \
                  -e "s|@CONFIG@|$CONFIG|g" -e "s|@CONFIG_DIR@|$CONFIG_DIR|g" \
                  -e "s|@USER@|$SERVICE_USER|g" "$template")

  if [ "$SERVICE_SCOPE" = "user" ]; then
    unit_dir="$HOME/.config/systemd/user"
    mkdir -p "$unit_dir"
    # A user unit has no User=/Group=: it already runs as the logged-in user,
    # and systemd refuses the directives in that scope.
    printf '%s\n' "$unit_body" | grep -v '^User=\|^Group=' > "$unit_dir/tentaflow.service"
    systemctl --user daemon-reload
    systemctl --user enable --now tentaflow.service
    # Without lingering the service stops at logout, which is not what
    # "starts with the system" means to anyone.
    loginctl enable-linger "$(id -un)" 2>/dev/null || warn "loginctl enable-linger failed - the service will stop at logout."
    ok "Service registered (systemd --user)"
  else
    printf '%s\n' "$unit_body" | $SUDO tee /etc/systemd/system/tentaflow.service >/dev/null
    $SUDO systemctl daemon-reload
    $SUDO systemctl enable --now tentaflow.service
    ok "Service registered and enabled (systemd)"
  fi
}

harden_platform() {
  if [ "$OS" = "macos" ]; then
    # An archive that ever passed through a browser or an app carries the
    # quarantine attribute, and Gatekeeper then kills the unsigned binary and
    # every dylib next to it with a dialog no daemon can answer.
    $SUDO xattr -dr com.apple.quarantine "$PREFIX/current" 2>/dev/null || true
    return
  fi
  [ "$USER_INSTALL" = "1" ] && return
  # Fedora/RHEL: files unpacked into /opt carry no service context, and SELinux
  # can block the JIT mappings wgpu/ggml need.
  if command -v restorecon >/dev/null 2>&1; then
    $SUDO restorecon -R "$PREFIX" 2>/dev/null || true
  fi
}

# Odczytujemy tylko jednoznaczne pola formatu generowanego przez init-config.
# Inne poprawne postacie TOML wymagają ręcznego ustalenia reguł zapory.
read_network_config() {
  $SUDO awk '
    function trim(v) { sub(/^[ \t]+/, "", v); sub(/[ \t\r]+$/, "", v); return v }
    /^[ \t]*#/ || /^[ \t]*$/ { next }
    /^[ \t]*\[/ {
      line=$0; sub(/[ \t]*#.*/, "", line); section=trim(line); next
    }
    section == "[protocols.openai_api]" || section == "[mesh]" {
      line=$0; sub(/[ \t]*#.*/, "", line)
      split_at=index(line, "="); if (!split_at) next
      key=trim(substr(line, 1, split_at-1)); value=trim(substr(line, split_at+1))
      if (key != "enabled" && !(section == "[mesh]" && key == "port") &&
          !(section == "[protocols.openai_api]" && key == "bind")) next
      field=section key; if (field in seen) { bad=1; next }; seen[field]=1
      if (key == "enabled") {
        if (value != "true" && value != "false") bad=1
      } else if (key == "port") {
        if (value !~ /^[0-9]+$/ || value+0 < 1 || value+0 > 65535) bad=1
      } else {
        if (value !~ /^"[0-9.]+:[0-9]+"$/ && value !~ /^"\[[0-9a-fA-F:.]+\]:[0-9]+"$/) bad=1
        value=substr(value, 2, length(value)-2)
        port=value; sub(/^.*:/, "", port)
        if (port !~ /^[0-9]+$/ || port+0 < 1 || port+0 > 65535) bad=1
      }
      values[field]=value
    }
    END {
      a="[protocols.openai_api]"; m="[mesh]"
      if (bad || !(a "enabled" in seen) || !(a "bind" in seen) ||
          !(m "enabled" in seen) || !(m "port" in seen)) exit 1
      print values[a "enabled"] "|" values[a "bind"] "|" values[m "enabled"] "|" values[m "port"]
    }
  ' "$CONFIG"
}

configure_firewall() {
  NETWORK_KNOWN=0
  if network_config=$(read_network_config); then
    IFS='|' read -r HTTPS_ENABLED BIND MESH_ENABLED MESH_PORT <<EOF
$network_config
EOF
    NETWORK_KNOWN=1
  else
    warn "Nie rozpoznano ustawień sieciowych w $CONFIG. Konfiguracja zachowana; zapora bez zmian. Sprawdź [protocols.openai_api] enabled/bind oraz [mesh] enabled/port i otwórz odpowiednio TCP/UDP ręcznie."
    return
  fi
  FIREWALL_PORTS=""
  bind_host="${BIND%:*}"
  if [ "$HTTPS_ENABLED" = "true" ]; then
    case "$bind_host" in
      127.*|'[::1]'|'[::ffff:127.'*)
        warn "HTTPS nasłuchuje tylko lokalnie ($BIND). W $CONFIG zmień [protocols.openai_api] bind na adres LAN lub 0.0.0.0:${BIND##*:} i zrestartuj usługę." ;;
      *) FIREWALL_PORTS="${BIND##*:}/tcp" ;;
    esac
  fi
  [ "$MESH_ENABLED" = "false" ] || FIREWALL_PORTS="$FIREWALL_PORTS $MESH_PORT/udp"
  [ -n "$FIREWALL_PORTS" ] || return 0
  if [ "$OS" = "macos" ] || [ "$USER_INSTALL" = "1" ]; then
    warn "Zapora systemowa bez zmian ($OS, user-install=$USER_INSTALL). Zezwól ręcznie na ruch do TentaFlow: $FIREWALL_PORTS. Bind mesh mogą dodatkowo ograniczać ustawienia w bazie aplikacji."
    return
  fi
  firewall_active=0
  if command -v firewall-cmd >/dev/null 2>&1; then
    if $SUDO firewall-cmd --state >/dev/null 2>&1; then
      firewall_active=1
      zones_output=$($SUDO firewall-cmd --get-active-zones) || die "Nie można odczytać aktywnych stref firewalld."
      zones=$(printf '%s\n' "$zones_output" | awk '/^[^ \t]/ { zone=$1 } /^[ \t]+(interfaces|sources):[ \t]*[^ \t]/ { if (!seen[zone]++) print zone }')
      if [ -z "$zones" ]; then
        zones=$($SUDO firewall-cmd --get-default-zone) || die "Nie można odczytać domyślnej strefy firewalld."
      fi
      [ -n "$zones" ] || die "Firewalld nie zwrócił strefy dla reguł TentaFlow."
      for zone in $zones; do
        for firewall_port in $FIREWALL_PORTS; do
          $SUDO firewall-cmd --zone="$zone" --add-port="$firewall_port" || die "Firewalld: nie udało się otworzyć $firewall_port w strefie $zone."
          $SUDO firewall-cmd --permanent --zone="$zone" --add-port="$firewall_port" || die "Firewalld: nie udało się utrwalić $firewall_port w strefie $zone."
        done
      done
      ok "Firewalld: $FIREWALL_PORTS (strefy: $zones)"
    else
      warn "Firewalld nie działa lub nie można odczytać jego stanu; reguły firewalld bez zmian."
    fi
  fi
  if command -v ufw >/dev/null 2>&1; then
    ufw_status=$($SUDO env LC_ALL=C ufw status) || die "Nie można odczytać stanu UFW; sprawdź zaporę ręcznie."
    if printf '%s\n' "$ufw_status" | grep -q '^Status: active$'; then
      firewall_active=1
      for firewall_port in $FIREWALL_PORTS; do
        $SUDO ufw allow "$firewall_port" || die "UFW: nie udało się otworzyć $firewall_port."
      done
      ok "UFW: $FIREWALL_PORTS"
    elif ! printf '%s\n' "$ufw_status" | grep -q '^Status: inactive$'; then
      die "Nierozpoznany stan UFW; sprawdź zaporę ręcznie."
    fi
  fi
  [ "$firewall_active" = "1" ] || warn "Nie znaleziono aktywnego firewalld/UFW. Inne zapory i reguły sieciowe wymagają ręcznego sprawdzenia: $FIREWALL_PORTS."
}

stop_if_running() {
  if [ "$OS" = "macos" ]; then
    # A running daemon holds the dylibs it loaded; replacing the version
    # directory underneath it is how you get a half-updated process.
    if [ "$SERVICE_SCOPE" = "user" ]; then
      launchctl bootout "gui/$(id -u)/ai.tentaflow" 2>/dev/null || true
    else
      $SUDO launchctl bootout system/ai.tentaflow 2>/dev/null || true
    fi
    return 0
  fi
  command -v systemctl >/dev/null 2>&1 || return 0
  if [ "$SERVICE_SCOPE" = "user" ]; then
    systemctl --user is-active --quiet tentaflow.service 2>/dev/null && {
      log "Stopping the running service before the swap"
      systemctl --user stop tentaflow.service
    }
  else
    $SUDO systemctl is-active --quiet tentaflow.service 2>/dev/null && {
      log "Stopping the running service before the swap"
      $SUDO systemctl stop tentaflow.service
    }
  fi
  return 0
}

# =============================================================================
# Run
# =============================================================================
echo ""
echo "${C_BOLD}TentaFlow installer${C_RESET}"
detect_pm
if [ -r /etc/os-release ]; then
  SYSTEM_NAME=$(. /etc/os-release; echo "${PRETTY_NAME:-$(uname -s)}")
elif [ "$OS" = "macos" ]; then
  SYSTEM_NAME="macOS $(sw_vers -productVersion 2>/dev/null || echo '')"
else
  SYSTEM_NAME=$(uname -s)
fi
echo "${C_DIM}  system:  $SYSTEM_NAME / $PM${C_RESET}"
echo "${C_DIM}  prefix:  $PREFIX${C_RESET}"
echo "${C_DIM}  data:    $DATA_DIR${C_RESET}"

check_libc_floor
choose_edition
choose_variant
check_cuda_runtime
install_runtime_deps
download_archive
stop_if_running
install_files
# Before write_config, which RUNS the freshly unpacked binary: on macOS the
# quarantine attribute has to be gone by then or Gatekeeper kills that very
# first invocation.
harden_platform
write_config
configure_firewall
create_service_user
write_receipt
register_service

echo ""
printf "%s%sDone.%s\n" "$C_GREEN" "$C_BOLD" "$C_RESET"
printf "  %sbinary:%s    $BIN_DIR/tentaflow\n" "$C_DIM" "$C_RESET"
printf "  %sversion:%s   $INSTALLED_VERSION ($EDITION/$VARIANT)\n" "$C_DIM" "$C_RESET"
if [ "$NETWORK_KNOWN" = "1" ] && [ "$HTTPS_ENABLED" = "true" ]; then
  case "${BIND%:*}" in
    0.0.0.0|'[::]') dashboard_address="<IP-serwera>:${BIND##*:}" ;;
    *) dashboard_address="$BIND" ;;
  esac
  printf "  %sdashboard:%s https://%s (bind: %s)\n" "$C_DIM" "$C_RESET" "$dashboard_address" "$BIND"
else
  printf "  dashboard: sprawdź HTTPS w %s\n" "$CONFIG"
fi
printf "  config:    %s\n" "$CONFIG"
echo ""
echo "  ${C_BOLD}First login: admin / admin${C_RESET} - change the password right after signing in."
if [ "${BIND%%:*}" = "0.0.0.0" ]; then
  warn "The server listens on every interface with the default password - change it NOW."
  warn "The certificate is self-signed; for a domain name set [server.tls].extra_sans in $CONFIG."
fi
echo ""
echo "  tentaflow status     service state, autostart, health"
echo "  tentaflow stop|start stop / start the service"
echo "  tentaflow update     update from GitHub Releases"
echo ""
