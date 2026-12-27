# syntax=docker/dockerfile:1
# Plane 2 — Vesper Zero-DB Execution Plane OCI image (linux/amd64, linux/arm64).
# Build context: repository root (`.`).

ARG RUST_IMAGE=rust:1.100.1-bookworm

FROM debian:bookworm-slim AS vmm-fetch

RUN apt-get update && apt-get install -y --no-install-recommends \
      ca-certificates \
      curl \
 && rm -rf /var/lib/apt/lists/*

ARG CLOUD_HYPERVISOR_VERSION=v55.0
ARG CLOUD_HYPERVISOR_SHA256_AMD64=ce7133bf535ed5a4e2a63ea1f26025445a5b1241f73ddfb81ff2fbcb2e803a59
ARG CLOUD_HYPERVISOR_SHA256_ARM64=446de7552dacc83bc86d1137e7ffa7c2d204cdda4850eac4f2d2666d63c0f697

ARG FIRECRACKER_VERSION=v1.18.0
ARG FIRECRACKER_SHA256_AMD64=1ac8eec866dd5eea14efecf6323e22b23eea24054545338a5b34bc5bca6623cd
ARG FIRECRACKER_SHA256_ARM64=2a6130ff0338901ff9d7fbd73ce046c6b1c6123889dc84a34d678aa53bd0c0c2

RUN set -eu; \
    arch="$(dpkg --print-architecture)"; \
    mkdir -p /out /tmp/vmm; \
    case "${arch}" in \
      amd64) \
        ch_asset="cloud-hypervisor-static"; \
        ch_sha="${CLOUD_HYPERVISOR_SHA256_AMD64}"; \
        fc_arch="x86_64"; \
        fc_sha="${FIRECRACKER_SHA256_AMD64}"; \
        ;; \
      arm64) \
        ch_asset="cloud-hypervisor-static-aarch64"; \
        ch_sha="${CLOUD_HYPERVISOR_SHA256_ARM64}"; \
        fc_arch="aarch64"; \
        fc_sha="${FIRECRACKER_SHA256_ARM64}"; \
        ;; \
      *) \
        echo "unsupported target architecture: ${arch}" >&2; \
        exit 1; \
        ;; \
    esac; \
    curl -fsSL -o /tmp/vmm/cloud-hypervisor \
      "https://github.com/cloud-hypervisor/cloud-hypervisor/releases/download/${CLOUD_HYPERVISOR_VERSION}/${ch_asset}"; \
    printf '%s  %s\n' "${ch_sha}" /tmp/vmm/cloud-hypervisor | sha256sum -c -; \
    install -Dm0755 /tmp/vmm/cloud-hypervisor /out/cloud-hypervisor; \
    \
    curl -fsSL -o /tmp/vmm/firecracker.tgz \
      "https://github.com/firecracker-microvm/firecracker/releases/download/${FIRECRACKER_VERSION}/firecracker-${FIRECRACKER_VERSION}-${fc_arch}.tgz"; \
    printf '%s  %s\n' "${fc_sha}" /tmp/vmm/firecracker.tgz | sha256sum -c -; \
    tar -xzf /tmp/vmm/firecracker.tgz -C /tmp/vmm \
      "release-${FIRECRACKER_VERSION}-${fc_arch}/firecracker-${FIRECRACKER_VERSION}-${fc_arch}"; \
    install -Dm0755 \
      "/tmp/vmm/release-${FIRECRACKER_VERSION}-${fc_arch}/firecracker-${FIRECRACKER_VERSION}-${fc_arch}" \
      /out/firecracker; \
    rm -rf /tmp/vmm

FROM ${RUST_IMAGE} AS virtiofsd-builder

ARG TARGETARCH
ARG CARGO_BUILD_JOBS=default

RUN apt-get update && apt-get install -y --no-install-recommends \
      curl \
      libcap-ng-dev \
      libseccomp-dev \
      mold \
      pkg-config \
 && rm -rf /var/lib/apt/lists/*

ENV RUSTFLAGS="-C link-arg=-fuse-ld=mold"

# Build Rust virtiofsd natively against Debian Bookworm (glibc 2.36, libcap-ng0,
# libseccomp2) from its pinned crates.io release tarball so both linux/amd64 and
# linux/arm64 link cleanly against debian:bookworm-slim at runtime.
# Kept in its own stage so source changes in Vesper do not invalidate this layer.
ARG VIRTIOFSD_VERSION=1.15.0
ARG VIRTIOFSD_CRATE_SHA256=aeac41b813d490bb11941595b0ba09e49b8884dbe0d47f5df2fd891c8e0ecace

RUN --mount=type=cache,id=vesper-cargo-registry,target=/usr/local/cargo/registry,sharing=locked \
    --mount=type=cache,id=vesper-virtiofsd-target-${TARGETARCH},target=/tmp/virtiofsd/target,sharing=locked \
    set -eu; \
    mkdir -p /out /tmp/virtiofsd; \
    curl -fsSL -o /tmp/virtiofsd/virtiofsd.crate \
      "https://static.crates.io/crates/virtiofsd/virtiofsd-${VIRTIOFSD_VERSION}.crate"; \
    printf '%s  %s\n' "${VIRTIOFSD_CRATE_SHA256}" /tmp/virtiofsd/virtiofsd.crate | sha256sum -c -; \
    tar -xzf /tmp/virtiofsd/virtiofsd.crate -C /tmp/virtiofsd; \
    cargo build \
      --manifest-path "/tmp/virtiofsd/virtiofsd-${VIRTIOFSD_VERSION}/Cargo.toml" \
      --target-dir /tmp/virtiofsd/target \
      --release \
      --locked; \
    install -Dm0755 /tmp/virtiofsd/target/release/virtiofsd /out/virtiofsd; \
    rm -rf "/tmp/virtiofsd/virtiofsd-${VIRTIOFSD_VERSION}" /tmp/virtiofsd/virtiofsd.crate

# Keep this stage byte-for-byte identical to vesper.Dockerfile's `builder` stage
# so BuildKit reuses both the stage layers and Cargo target cache mount when
# both images are built on the same runner.
FROM ${RUST_IMAGE} AS builder

ARG TARGETARCH
ARG CARGO_BUILD_JOBS=default

RUN apt-get update && apt-get install -y --no-install-recommends \
      cmake \
      mold \
      pkg-config \
 && rm -rf /var/lib/apt/lists/*

ENV RUSTFLAGS="-C link-arg=-fuse-ld=mold"

WORKDIR /src
COPY rust-toolchain.toml ./
COPY api ./api
COPY assets ./assets
COPY migrations ./migrations
COPY protocol ./protocol
COPY macos/Sources/VesperCore/Resources/designs ./macos/Sources/VesperCore/Resources/designs
COPY rust/Cargo.toml rust/Cargo.lock rust/clippy.toml ./rust/
COPY rust/bins ./rust/bins
COPY rust/crates ./rust/crates
COPY rust/vesper-app-core ./rust/vesper-app-core
COPY rust/vesper-client ./rust/vesper-client
COPY rust/vesper-codegraph ./rust/vesper-codegraph
COPY rust/vesper-sandbox ./rust/vesper-sandbox
COPY rust/vesper-transport ./rust/vesper-transport
COPY rust/vesper-tui ./rust/vesper-tui
COPY rust/xtask ./rust/xtask

RUN --mount=type=cache,id=vesper-cargo-registry,target=/usr/local/cargo/registry,sharing=locked \
    --mount=type=cache,id=vesper-cargo-git,target=/usr/local/cargo/git,sharing=locked \
    --mount=type=cache,id=vesper-cargo-target-${TARGETARCH},target=/src/rust/target,sharing=locked \
    cargo build --manifest-path rust/Cargo.toml --release -p vesper --bin vesper -p vesper-sandbox --bin vesper-sandbox --locked \
 && install -Dm0755 rust/target/release/vesper /out/vesper \
 && install -Dm0755 rust/target/release/vesper-sandbox /out/vesper-sandbox

FROM agent-base AS runtime

# Turns run on this image's own filesystem (bwrap binds `/` read-only, `host`
# runs in the pod), so it is built on agent-base: the toolchain microVM turns
# boot (`deploy/agent-base/Dockerfile`, Debian Bookworm), with the same pinned
# claude, codex and agy, git, gh, Nix and Playwright's browser. Bump them
# there only. `agent-base` is a named build context; build with
# `docker buildx bake -f deploy/docker/docker-bake.hcl vesper-runner`, which
# builds it from deploy/agent-base, or pass
# `--build-context agent-base=docker-image://vesper/agent-base:latest`.

LABEL org.opencontainers.image.title="vesper-runner" \
      org.opencontainers.image.description="Vesper Execution Plane (KVM microVM & rootless bubblewrap runner)" \
      org.opencontainers.image.source="https://github.com/liamphmurphy/vesper"

# agent-base ends as its `node` user.
USER root
RUN apt-get update && apt-get install -y --no-install-recommends \
      bubblewrap \
      ca-certificates \
      curl \
      e2fsprogs \
      git \
      iproute2 \
      libcap-ng0 \
      libseccomp2 \
      uidmap \
 && rm -rf /var/lib/apt/lists/*

COPY --from=vmm-fetch /out/cloud-hypervisor /usr/local/bin/cloud-hypervisor
COPY --from=vmm-fetch /out/firecracker /usr/local/bin/firecracker
COPY --from=virtiofsd-builder /out/virtiofsd /usr/libexec/virtiofsd
RUN chmod 0755 /usr/local/bin/cloud-hypervisor /usr/local/bin/firecracker /usr/libexec/virtiofsd \
 && ln -sf /usr/libexec/virtiofsd /usr/local/bin/virtiofsd \
 && /usr/local/bin/cloud-hypervisor --version >/dev/null \
 && /usr/local/bin/firecracker --version >/dev/null \
 && /usr/libexec/virtiofsd --version >/dev/null \
 && bwrap --version >/dev/null

RUN groupadd --gid 65532 vesper-runner \
 && useradd --uid 65532 --gid 65532 --home-dir /var/lib/vesper-runner --no-create-home --shell /usr/sbin/nologin vesper-runner \
 && mkdir -p /var/lib/vesper-runner/images /tmp \
 && chown -R 65532:65532 /var/lib/vesper-runner \
 && chmod 0750 /var/lib/vesper-runner /var/lib/vesper-runner/images \
 && chmod 1777 /tmp

COPY --from=builder /out/vesper /usr/local/bin/vesper
COPY deploy/docker/vesper-runner-entrypoint.sh /usr/local/bin/vesper-runner-entrypoint.sh
RUN chmod 0755 /usr/local/bin/vesper /usr/local/bin/vesper-runner-entrypoint.sh

# `auto` runs turns in rootless bwrap (installed above). A standalone runner cannot run
# microVMs yet (`vesper runner` refuses microvm); `host` runs turns unsandboxed.
ENV RUNNER_BACKEND=auto \
    RUNNER_DATA_DIR=/var/lib/vesper-runner \
    VESPER_VIRTIOFSD_BIN=/usr/libexec/virtiofsd \
    HOME=/var/lib/vesper-runner

WORKDIR /var/lib/vesper-runner
USER 65532:65532

# Every harness CLI must start for the runner's user: an image without one
# fails every turn of that harness, so it fails the build instead. Their
# first run writes state under $HOME, kept out of the image.
RUN set -eu; \
    check_home="$(mktemp -d)"; \
    HOME="${check_home}" claude --version; \
    HOME="${check_home}" codex --version; \
    HOME="${check_home}" agy --version; \
    rm -rf "${check_home}"

ENTRYPOINT ["/usr/local/bin/vesper-runner-entrypoint.sh"]
CMD []
