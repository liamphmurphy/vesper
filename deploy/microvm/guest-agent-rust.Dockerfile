# syntax=docker/dockerfile:1
# Builds a 100% static linux/arm64 musl binary of rust/bins/vesper-guest-agent
# (/sbin/init inside Vesper microVMs). Build context is `rust/`.
ARG RUST_ALPINE_IMAGE=rust:1.95-alpine
FROM --platform=linux/arm64 ${RUST_ALPINE_IMAGE} AS builder

RUN apk add --no-cache musl-dev binutils file >/dev/null

WORKDIR /src/rust
COPY Cargo.toml Cargo.lock ./
COPY crates ./crates
COPY bins ./bins
COPY vesper-client ./vesper-client
COPY vesper-codegraph ./vesper-codegraph
COPY vesper-sandbox ./vesper-sandbox
COPY vesper-transport ./vesper-transport
COPY vesper-tui ./vesper-tui

RUN RUSTFLAGS="-C target-feature=+crt-static" \
    cargo build \
      --locked \
      --release \
      --target aarch64-unknown-linux-musl \
      -p vesper-guest-agent \
      --bin vesper-guest-agent \
 && cp target/aarch64-unknown-linux-musl/release/vesper-guest-agent /vesper-guest-agent \
 && strip /vesper-guest-agent \
 && chmod 0755 /vesper-guest-agent \
 && file /vesper-guest-agent \
 && if readelf -d /vesper-guest-agent 2>/dev/null | grep -q 'NEEDED'; then \
      echo "ERROR: vesper-guest-agent has dynamic library dependencies:" >&2; \
      readelf -d /vesper-guest-agent >&2; \
      exit 1; \
    fi

FROM scratch
COPY --from=builder /vesper-guest-agent /vesper-guest-agent
