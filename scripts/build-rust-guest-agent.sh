#!/usr/bin/env bash
# Builds the Rust microVM guest binaries (`vesper-guest-agent`, `vesper-mac`,
# `vesper-screenshot`) as 100% static linux/arm64 musl ELFs inside Docker.
#
# Usage:
#   scripts/build-rust-guest-agent.sh [output-path]
#   scripts/build-rust-guest-agent.sh --out-dir DIR
#
# With a single positional path (or no arguments), extracts `vesper-guest-agent`
# to that path (default `.vesper-run/vesper-guest-agent-linux-arm64`).
# With `--out-dir DIR`, extracts `vesper-guest-agent`, `mac`, and `screenshot`
# into `DIR` in a single Docker build.
set -euo pipefail

script_dir="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
repo_root="$(cd "${script_dir}/.." && pwd)"
out_path=""
out_dir=""

while [[ $# -gt 0 ]]; do
  case "$1" in
    --out-dir)
      [[ $# -ge 2 ]] || { echo "error: --out-dir requires a directory" >&2; exit 2; }
      out_dir="$2"
      shift 2
      ;;
    *)
      if [[ -z "${out_path}" ]]; then
        out_path="$1"
        shift
      else
        echo "error: unexpected argument: $1" >&2
        exit 2
      fi
      ;;
  esac
done

if [[ -z "${out_dir}" && -z "${out_path}" ]]; then
  out_path="${repo_root}/.vesper-run/vesper-guest-agent-linux-arm64"
fi

image_tag="vesper/rust-guest-agent-export:$$"

if ! command -v docker >/dev/null 2>&1 || ! docker info >/dev/null 2>&1; then
  echo "error: Docker is required to build the static musl guest binaries." >&2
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

echo "Building static linux/arm64 musl Rust guest binaries..." >&2
docker build \
  --platform linux/arm64 \
  "${build_args[@]}" \
  -f "${repo_root}/deploy/microvm/guest-agent-rust.Dockerfile" \
  -t "${image_tag}" \
  "${repo_root}/rust" >&2

cid="$(docker create --platform linux/arm64 "${image_tag}" /vesper-guest-agent)"

extract_bin() {
  local src_name="$1"
  local dest="$2"
  mkdir -p "$(dirname "${dest}")"
  local tmp_out="${dest}.tmp.$$"
  docker cp "${cid}:/${src_name}" "${tmp_out}"
  chmod 0755 "${tmp_out}"
  mv -f "${tmp_out}" "${dest}"
  if command -v readelf >/dev/null 2>&1; then
    if readelf -d "${dest}" 2>/dev/null | grep -q 'NEEDED'; then
      echo "error: ${dest} is not statically linked" >&2
      readelf -d "${dest}" >&2
      exit 1
    fi
  fi
  ls -lh "${dest}" >&2
  if command -v file >/dev/null 2>&1; then
    file "${dest}" >&2
  fi
}

if [[ -n "${out_dir}" ]]; then
  extract_bin "vesper-guest-agent" "${out_dir}/vesper-guest-agent"
  extract_bin "vesper-mac" "${out_dir}/mac"
  extract_bin "vesper-screenshot" "${out_dir}/screenshot"
  printf '%s\n' "${out_dir}"
else
  extract_bin "vesper-guest-agent" "${out_path}"
  printf '%s\n' "${out_path}"
fi
