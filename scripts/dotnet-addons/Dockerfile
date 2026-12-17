# =============================================================================
# File: scripts/dotnet-addons/Dockerfile
# Purpose: Linux toolchain for the bundled C# addons on hosts that have no
#          NativeAOT-LLVM host package (macOS). tentaflow-core/build.rs builds
#          this image and runs `dotnet publish -r wasi-wasm` in it.
#
# Every pin comes from scripts/versions.env as a build arg; this file carries
# no version or checksum of its own. build.rs tags the image by a hash of this
# file plus the args, so a pin change builds a new image and nothing else does.
# =============================================================================
ARG DOTNET_SDK_IMAGE
ARG DOTNET_SDK_CHANNEL
ARG DOTNET_SDK_IMAGE_DIGEST
FROM ${DOTNET_SDK_IMAGE}:${DOTNET_SDK_CHANNEL}@${DOTNET_SDK_IMAGE_DIGEST}

ARG WASI_SDK_VERSION
ARG WASI_SDK_HOST
ARG WASI_SDK_SHA256

# The archive is verified before extraction: a mismatch fails the image build.
RUN set -eu; \
    name="wasi-sdk-${WASI_SDK_VERSION}-${WASI_SDK_HOST}"; \
    curl -fsSL --retry 3 -o /tmp/wasi-sdk.tar.gz \
      "https://github.com/WebAssembly/wasi-sdk/releases/download/wasi-sdk-${WASI_SDK_VERSION%%.*}/${name}.tar.gz"; \
    echo "${WASI_SDK_SHA256}  /tmp/wasi-sdk.tar.gz" | sha256sum -c -; \
    tar -xzf /tmp/wasi-sdk.tar.gz -C /opt; \
    mv "/opt/${name}" /opt/wasi-sdk; \
    rm /tmp/wasi-sdk.tar.gz; \
    test -x /opt/wasi-sdk/bin/wasm-ld

# The container runs as the host uid, which has no home in the image. A named
# volume mounted on /nuget is seeded from this directory, so the world-writable
# mode carries over and any uid can fill the package cache.
RUN mkdir -m 1777 /nuget /home/build

ENV WASI_SDK_PATH=/opt/wasi-sdk \
    NUGET_PACKAGES=/nuget \
    HOME=/home/build \
    DOTNET_CLI_HOME=/home/build \
    DOTNET_NOLOGO=1 \
    DOTNET_CLI_TELEMETRY_OPTOUT=1 \
    DOTNET_SKIP_FIRST_TIME_EXPERIENCE=1
