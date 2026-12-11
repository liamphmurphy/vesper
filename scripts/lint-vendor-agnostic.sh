#!/usr/bin/env bash
# Diff-scoped vendor-agnostic tooling gate, delegating to `rust/xtask`.
# Usage: scripts/lint-vendor-agnostic.sh [--diff-file PATH] [--repo-root PATH]
set -euo pipefail

repo_root="$(cd "$(dirname "$0")/.." && pwd)"
export CARGO_TARGET_DIR="${XTASK_TARGET_DIR:-${TMPDIR:-/tmp}/vesper-xtask-target}"
exec cargo run -q --manifest-path "$repo_root/rust/Cargo.toml" -p xtask -- lint-vendor "$@"
