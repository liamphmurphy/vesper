#!/usr/bin/env bash
# Builds the Rust `vesper-guest-agent` as a 100% static linux/arm64 musl ELF
# binary inside Docker and writes it to the requested output path.
#
# Usage:
#   scripts/build-rust-guest-agent.sh [output-path]
#
# Defaults to `.vesper-run/vesper-guest-agent-linux-arm64`.
set -euo pipefail

script_dir="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
repo_root="$(cd "${script_dir}/.." && pwd)"
out_path="${1:-${repo_root}/.vesper-run/vesper-guest-agent-linux-arm64}"
image_tag="vesper/rust-guest-agent-export:$$"

if ! command -v docker >/dev/null 2>&1 || ! docker info >/dev/null 2>&1; then
  echo "error: Docker is required to build the static musl vesper-guest-agent binary." >&2
  exit 1
fi

cid=""
cleanup() {
  if [[ -n "${cid}" ]]; then
    docker rm -f "${cid}" >/dev/null 2>&1 || true
  fi
  docker rmi -f "${image_tag}" >/dev/null 2>&1 || true
}
trap cleanup EXIT

build_args=()
if [[ -n "${VESPER_RUST_ALPINE_IMAGE:-}" ]]; then
  build_args+=(--build-arg "RUST_ALPINE_IMAGE=${VESPER_RUST_ALPINE_IMAGE}")
fi

echo "Building static linux/arm64 musl vesper-guest-agent..." >&2
docker build \
  --platform linux/arm64 \
  "${build_args[@]}" \
  -f "${repo_root}/deploy/microvm/guest-agent-rust.Dockerfile" \
  -t "${image_tag}" \
  "${repo_root}/rust" >&2

mkdir -p "$(dirname "${out_path}")"
cid="$(docker create --platform linux/arm64 "${image_tag}" /vesper-guest-agent)"
tmp_out="${out_path}.tmp.$$"
docker cp "${cid}:/vesper-guest-agent" "${tmp_out}"
chmod 0755 "${tmp_out}"
mv -f "${tmp_out}" "${out_path}"

if command -v readelf >/dev/null 2>&1; then
  if readelf -d "${out_path}" 2>/dev/null | grep -q 'NEEDED'; then
    echo "error: ${out_path} is not statically linked" >&2
    readelf -d "${out_path}" >&2
    exit 1
  fi
fi

ls -lh "${out_path}" >&2
if command -v file >/dev/null 2>&1; then
  file "${out_path}" >&2
fi
printf '%s\n' "${out_path}"
