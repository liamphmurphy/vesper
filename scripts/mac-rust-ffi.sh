#!/usr/bin/env bash
# For agent runs: the macOS VM (`mac`) has no Rust toolchain and no network, so build
# VesperClientFFI here on Linux (scripts/build-rust-apple.sh cross-compiles the Apple static
# libraries) and hand it to the VM's checkout.
#
# `mac` mirrors only tracked files and untracked ones git doesn't ignore, and macos/staged/ is
# ignored, so the output travels as a short-lived untracked archive and is unpacked into the VM's
# macos/staged/, where it stays across later `mac` calls. The VM's own build then finds the stamp
# current and runs no cargo.
#
# Usage: scripts/mac-rust-ffi.sh && mac make -C macos swift-build
set -euo pipefail

repo_root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
"${repo_root}/scripts/build-rust-apple.sh"

handoff=".vesper-rust-ffi-handoff.tar.gz"
cleanup() { rm -f "${repo_root}/${handoff}"; }
trap cleanup EXIT
tar -czf "${repo_root}/${handoff}" -C "${repo_root}/macos/staged" rust-ffi
cd "${repo_root}"
mac sh -c "rm -rf macos/staged/rust-ffi && mkdir -p macos/staged && tar -xzf ${handoff} -C macos/staged && rm -f ${handoff}"
echo "==> VesperClientFFI staged in the macOS VM" >&2
