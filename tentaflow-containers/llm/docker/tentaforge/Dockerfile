# =============================================================================
# File: Dockerfile
# Purpose: The TentaForge engine as an image, direct-http (no sidecar). The
#          image holds the Rust toolchain, the launcher of the native deploy
#          (llm/native/tentaforge/server) and the engine that launcher built
#          from the newest public source when the image was built. A container
#          runs `tenta serve` on 0.0.0.0:${PORT} from that build. A deploy
#          (TENTAFLOW_DEPLOY=1, once a container) fetches the source again and
#          rebuilds what moved; a restart builds nothing. The build is under
#          /opt/tentaforge (TentaFlow keeps it in a volume of its own, so every
#          container of the engine runs the last deploy's build). The engine
#          fetches the models it serves by itself, into /data/models/tentaforge:
#          TentaFlow mounts the node's shared models root there, and the engine
#          runs as that root's owner, so a native engine serves the same files.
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
ENV TENTAFLOW_ENGINE_HOME=/opt/tentaforge
RUN chmod 0755 /usr/local/bin/tentaforge-server && tentaforge-server --update \
    && mkdir -p /data/models

# The models root is mounted at /data/models; TentaFlow names it as well.
ENV HF_HOME=/data/models \
    HF_HUB_CACHE=/data/models \
    TENTAFORGE_DEPLOY_DONE=/var/lib/tentaforge-deploy-done \
    TENTAFORGE_BIND=0.0.0.0 \
    PORT=8000
EXPOSE 8000
ENTRYPOINT ["/usr/local/bin/tentaforge-server"]
