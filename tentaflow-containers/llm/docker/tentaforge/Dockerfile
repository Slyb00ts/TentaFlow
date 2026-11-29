# =============================================================================
# File: Dockerfile
# Purpose: The TentaForge engine as an image, direct-http (no sidecar). The
#          image holds the Rust toolchain, the launcher of the native deploy
#          (llm/native/tentaforge/server) and the engine that launcher built
#          from the newest public source when the image was built. At every
#          start the launcher fetches the source again, rebuilds what moved
#          (inside the container, never on a volume) and runs `tenta serve` on
#          0.0.0.0:${PORT}. Only the models the engine downloads are kept
#          outside, under /data/models.
#          No vendor toolkit is in the image: an AMD RDNA4 card is reached
#          through the device nodes /dev/kfd and /dev/dri, an NVIDIA card
#          through the driver's own library that `--gpus` mounts.
#          The build context is the bundle root, as for every engine image.
#
#          By hand, from the bundle root:
#            docker build -f tentaflow-containers/llm/docker/tentaforge/Dockerfile -t tentaforge .
#            docker run --device /dev/kfd --device /dev/dri -p 8000:8000 \
#              -v tentaforge-models:/data/models -e MODEL=qwen3.8-27b-mxfp4 tentaforge
#          The access token is in the log line `tenta serve credential=<token>`.
# =============================================================================

FROM ubuntu:24.04
RUN apt-get update && apt-get install -y --no-install-recommends \
      build-essential ca-certificates curl git \
    && rm -rf /var/lib/apt/lists/*

# The workspace's `rust-version`.
ARG RUST_TOOLCHAIN=1.98
ENV RUSTUP_HOME=/opt/rustup \
    CARGO_HOME=/opt/cargo \
    PATH="/opt/cargo/bin:${PATH}"
RUN curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs \
    | sh -s -- -y --profile minimal --no-modify-path --default-toolchain "${RUST_TOOLCHAIN}"

COPY tentaflow-containers/llm/native/tentaforge/server /usr/local/bin/tentaforge-server
ENV TENTAFORGE_HOME=/opt/tentaforge
RUN chmod 0755 /usr/local/bin/tentaforge-server && tentaforge-server --update

ENV XDG_CACHE_HOME=/data/models \
    TENTAFORGE_BIND=0.0.0.0 \
    PORT=8000
EXPOSE 8000
ENTRYPOINT ["/usr/local/bin/tentaforge-server"]
