# syntax=docker/dockerfile:1
# Plane 1 — Vesper Control Plane OCI image (linux/amd64, linux/arm64).
# Build context: repository root (`.`).

ARG RUST_IMAGE=rust:1.100.1-bookworm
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

FROM debian:bookworm-slim AS runtime

LABEL org.opencontainers.image.title="vesper" \
      org.opencontainers.image.description="Vesper Control Plane (HTTP API, realtime SSE/WS hub, migrations, background workers)" \
      org.opencontainers.image.source="https://github.com/liamphmurphy/vesper"

RUN apt-get update && apt-get install -y --no-install-recommends \
      ca-certificates \
      curl \
      fonts-dejavu-core \
 && rm -rf /var/lib/apt/lists/*

RUN groupadd --gid 65532 vesper \
 && useradd --uid 65532 --gid 65532 --home-dir /var/lib/vesper --no-create-home --shell /usr/sbin/nologin vesper \
 && mkdir -p /var/lib/vesper/blobs /tmp \
 && chown -R 65532:65532 /var/lib/vesper \
 && chmod 0750 /var/lib/vesper /var/lib/vesper/blobs \
 && chmod 1777 /tmp

COPY --from=builder /src/assets/fonts/designs /usr/share/fonts/truetype/dejavu/designs
COPY --from=builder /src/assets/fonts/slides /usr/share/fonts/truetype/dejavu/slides
COPY --from=builder /out/vesper /usr/local/bin/vesper
# Code Mode's run_script starts this sidecar from beside the server binary
# (`codemode::resolve_bin`); without it every script fails to start.
COPY --from=builder /out/vesper-sandbox /usr/local/bin/vesper-sandbox
RUN chmod 0755 /usr/local/bin/vesper /usr/local/bin/vesper-sandbox

ENV API_ADDR=0.0.0.0:8000 \
    BLOB_DIR=/var/lib/vesper/blobs \
    SEARCH_INDEX_DIR=/var/lib/vesper/blobs/.search-index \
    VESPER_FONTS_DIR=/usr/share/fonts/truetype/dejavu \
    HOME=/tmp

WORKDIR /var/lib/vesper
EXPOSE 8000

HEALTHCHECK --interval=15s --timeout=5s --start-period=10s --retries=3 \
  CMD ["/usr/local/bin/vesper", "healthcheck"]

USER 65532:65532
ENTRYPOINT ["/usr/local/bin/vesper"]
CMD ["serve"]
