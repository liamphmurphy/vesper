#!/usr/bin/env bash
set -euo pipefail

script_dir="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
repo_root="$(cd "${script_dir}/.." && pwd)"
res_dir="${repo_root}/macos/staged"
img_cache="${VESPER_IMAGES_DIR:-${HOME}/.cache/vesper/images}"

mkdir -p "${res_dir}/bin" "${res_dir}/images"

# A bundle staged before bundle-postgres-darwin.sh patched the tzdata path still
# points postgres at the build host's /nix/store, so it runs here but can't load
# any time zone, not even UTC, on a Mac without Nix. Rebuild it instead.
if [[ -x "${res_dir}/postgres/bin/postgres" ]] &&
  grep -rqaE '/nix/store/[0-9a-z]{32}-tzdata-' "${res_dir}/postgres/bin" "${res_dir}/postgres/lib"; then
  echo "Staged PostgreSQL bundle still has a /nix/store tzdata path; rebuilding it..."
  bash "${repo_root}/scripts/bundle-postgres-darwin.sh" "${res_dir}/postgres"
elif [[ ! -x "${res_dir}/postgres/bin/postgres" ]]; then
  echo "Staging relocatable PostgreSQL 17 bundle..."
  bash "${repo_root}/scripts/bundle-postgres-darwin.sh" "${res_dir}/postgres"
else
  echo "Using existing staged PostgreSQL bundle at ${res_dir}/postgres"
fi

echo "Staging bundled fonts (Inter + Liberation)..."
rm -rf "${res_dir}/design-worker" "${res_dir}/web" "${res_dir}/fonts"
mkdir -p "${res_dir}/fonts"
cp -R "${repo_root}/assets/fonts/." "${res_dir}/fonts/"

echo "Building Rust vesper binary..."
if ! command -v cargo >/dev/null 2>&1; then
  echo "Missing cargo (install cargo/rustc to build Rust vesper)" >&2
  exit 1
fi
cargo build --manifest-path "${repo_root}/rust/Cargo.toml" --release -p vesper --bin vesper
cp -f "${repo_root}/rust/target/release/vesper" "${res_dir}/bin/vesper"
chmod 0755 "${res_dir}/bin/vesper"

# The Swift package links the Rust client core (macos/Package.swift), so SwiftPM can't load it
# until VesperClientFFI is staged. Skips when current.
if [[ "$(uname -s)" == "Darwin" ]] && command -v swift >/dev/null 2>&1; then
  "${repo_root}/scripts/build-rust-apple.sh" --macos-only
fi

# Stage the native Apple Silicon Vision matting CLI if Swift is available on macOS
# (or if a prebuilt release binary is already present in macos/.build).
if [[ "$(uname -s)" == "Darwin" ]] && command -v swift >/dev/null 2>&1; then
  echo "Building vesper-matte (darwin/arm64) Vision matting helper..."
  swift build --package-path "${repo_root}/macos" -c release --product vesper-matte
  matte_bin="$(swift build --package-path "${repo_root}/macos" -c release --show-bin-path)/vesper-matte"
  if [[ -x "${matte_bin}" ]]; then
    cp -f "${matte_bin}" "${res_dir}/bin/vesper-matte"
    chmod 0755 "${res_dir}/bin/vesper-matte"
  fi
elif [[ -x "${repo_root}/macos/.build/release/vesper-matte" ]]; then
  cp -f "${repo_root}/macos/.build/release/vesper-matte" "${res_dir}/bin/vesper-matte"
  chmod 0755 "${res_dir}/bin/vesper-matte"
fi

# Stage the native offline HTML-to-PDF helper behind render_pdf.
if [[ "$(uname -s)" == "Darwin" ]] && command -v swift >/dev/null 2>&1; then
  echo "Building vesper-pdf (darwin/arm64) WebKit PDF helper..."
  swift build --package-path "${repo_root}/macos" -c release --product vesper-pdf
  pdf_bin="$(swift build --package-path "${repo_root}/macos" -c release --show-bin-path)/vesper-pdf"
  if [[ -x "${pdf_bin}" ]]; then
    cp -f "${pdf_bin}" "${res_dir}/bin/vesper-pdf"
    chmod 0755 "${res_dir}/bin/vesper-pdf"
  fi
elif [[ -x "${repo_root}/macos/.build/release/vesper-pdf" ]]; then
  cp -f "${repo_root}/macos/.build/release/vesper-pdf" "${res_dir}/bin/vesper-pdf"
  chmod 0755 "${res_dir}/bin/vesper-pdf"
fi

# Stage the native Apple Virtualization.framework helper spoken to by the Rust runner
# over Unix socket + SCM_RIGHTS (macos/Sources/VesperVZ).
if [[ "$(uname -s)" == "Darwin" ]] && command -v swift >/dev/null 2>&1; then
  echo "Building vesper-vz (darwin/arm64) Virtualization.framework helper..."
  swift build --package-path "${repo_root}/macos" -c release --product vesper-vz
  vz_bin="$(swift build --package-path "${repo_root}/macos" -c release --show-bin-path)/vesper-vz"
  if [[ -x "${vz_bin}" ]]; then
    cp -f "${vz_bin}" "${res_dir}/bin/vesper-vz"
    chmod 0755 "${res_dir}/bin/vesper-vz"
  fi
elif [[ -x "${repo_root}/macos/.build/release/vesper-vz" ]]; then
  cp -f "${repo_root}/macos/.build/release/vesper-vz" "${res_dir}/bin/vesper-vz"
  chmod 0755 "${res_dir}/bin/vesper-vz"
fi

# Stage the Rust sidecar helpers: vesper-sandbox (Code Mode JS sandbox) and
# vesper-codegraph (polyglot tree-sitter symbol indexer + native grep).
if command -v cargo >/dev/null 2>&1; then
  echo "Building Rust sidecar helpers (vesper-sandbox, vesper-codegraph)..."
  cargo build --manifest-path "${repo_root}/rust/Cargo.toml" --release \
    -p vesper-sandbox --bin vesper-sandbox \
    -p vesper-codegraph --bin vesper-codegraph
fi
# vesper-contained-exec (contained turns' Seatbelt helper) is a workspace of
# its own (rust/contained-exec/Cargo.toml explains why); the node finds it
# beside bin/vesper. Without it, contained turns refuse to run.
if command -v cargo >/dev/null 2>&1; then
  echo "Building the contained-turn sandbox helper (vesper-contained-exec)..."
  cargo build --manifest-path "${repo_root}/rust/contained-exec/Cargo.toml" --release
fi
if [[ -x "${repo_root}/rust/contained-exec/target/release/vesper-contained-exec" ]]; then
  cp -f "${repo_root}/rust/contained-exec/target/release/vesper-contained-exec" "${res_dir}/bin/vesper-contained-exec"
  chmod 0755 "${res_dir}/bin/vesper-contained-exec"
else
  echo "warning: vesper-contained-exec missing; contained turns will refuse to run" >&2
fi
for rust_bin in vesper-sandbox vesper-codegraph; do
  if [[ -x "${repo_root}/rust/target/release/${rust_bin}" ]]; then
    cp -f "${repo_root}/rust/target/release/${rust_bin}" "${res_dir}/bin/${rust_bin}"
    chmod 0755 "${res_dir}/bin/${rust_bin}"
  elif [[ "${rust_bin}" == "vesper-sandbox" ]]; then
    echo "Missing ${rust_bin} (install cargo/rustc and run make build-rust)" >&2
    exit 1
  fi
done

if [[ ! -s "${img_cache}/vmlinux" ]]; then
  echo "Missing ${img_cache}/vmlinux (run make mac-app or deploy/microvm/build-images.sh --auto)" >&2
  exit 1
fi
rm -rf "${res_dir}/images"
mkdir -p "${res_dir}/images"
cp -f "${img_cache}/vmlinux" "${res_dir}/images/vmlinux"
if [[ -f "${img_cache}/vmlinux.sha256" ]]; then
  cp -f "${img_cache}/vmlinux.sha256" "${res_dir}/images/vmlinux.sha256"
fi
if [[ -f "${img_cache}/agent-base.erofs.sha256" ]]; then
  cp -f "${img_cache}/agent-base.erofs.sha256" "${res_dir}/images/agent-base.erofs.sha256"
fi
if [[ -f "${img_cache}/desktop-base.erofs.sha256" ]]; then
  cp -f "${img_cache}/desktop-base.erofs.sha256" "${res_dir}/images/desktop-base.erofs.sha256"
fi

echo "Staged macOS app resources:"
du -sh "${res_dir}/bin" "${res_dir}/postgres" "${res_dir}/images" "${res_dir}/fonts"
