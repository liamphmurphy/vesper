# syntax=docker/dockerfile:1
# Builds 100% static linux/arm64 musl binaries for the microVM rootfs:
#   - vesper-guest-agent (/sbin/init)
#   - vesper-mac         (/usr/local/bin/mac)
#   - vesper-screenshot  (/usr/local/bin/screenshot)
# Build context is `rust/`.
ARG RUST_ALPINE_IMAGE=rust:1.100.1-alpine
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
COPY vesper-app-core ./vesper-app-core
COPY vesper-tui ./vesper-tui
COPY xtask ./xtask

RUN RUSTFLAGS="-C target-feature=+crt-static" \
    cargo build \
      --locked \
      --release \
      --target aarch64-unknown-linux-musl \
      -p vesper-guest-agent --bin vesper-guest-agent \
      -p vesper-mac --bin vesper-mac \
      -p vesper-screenshot --bin vesper-screenshot \
 && for bin in vesper-guest-agent vesper-mac vesper-screenshot; do \
      cp "target/aarch64-unknown-linux-musl/release/${bin}" "/${bin}"; \
      strip "/${bin}"; \
      chmod 0755 "/${bin}"; \
      file "/${bin}"; \
      if readelf -d "/${bin}" 2>/dev/null | grep -q 'NEEDED'; then \
        echo "ERROR: ${bin} has dynamic library dependencies:" >&2; \
        readelf -d "/${bin}" >&2; \
        exit 1; \
      fi; \
    done

FROM scratch
COPY --from=builder /vesper-guest-agent /vesper-guest-agent
COPY --from=builder /vesper-mac /vesper-mac
COPY --from=builder /vesper-screenshot /vesper-screenshot
