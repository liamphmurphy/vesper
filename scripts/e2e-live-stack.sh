#!/usr/bin/env bash
# Starts a disposable local `vesper serve` + `vesper runner` (`fake-harness`) stack
# against DATABASE_URL (VESPER_NO_SIGNIN=1), exports VESPER_LIVE_API_URL, and runs "$@".
set -euo pipefail

repo_root="$(cd "$(dirname "$0")/.." && pwd)"
: "${DATABASE_URL:?DATABASE_URL must be set}"

tmp="$(mktemp -d)"
serve_pid=""
runner_pid=""
cleanup() {
  [[ -n "$runner_pid" ]] && kill "$runner_pid" 2>/dev/null || true
  [[ -n "$serve_pid" ]] && kill "$serve_pid" 2>/dev/null || true
  rm -rf "$tmp"
}
trap cleanup EXIT

mkdir -p "$tmp/bin" "$tmp/blobs" "$tmp/runs"
if [[ "${VESPER_SERVER_RUST:-1}" = "1" ]]; then
  cargo build --manifest-path "$repo_root/rust/Cargo.toml" \
    -p vesper --bin vesper \
    -p fake-harness --bin fake-harness
  cp "$repo_root/rust/target/debug/vesper" "$tmp/bin/vesper"
  cp "$repo_root/rust/target/debug/fake-harness" "$tmp/bin/fake-harness"
else
  go -C "$repo_root/server" build -o "$tmp/bin/vesper" ./cmd/vesper
  go -C "$repo_root/server" build -o "$tmp/bin/fake-harness" ./cmd/fake-harness
fi
ln -sf fake-harness "$tmp/bin/claude"
ln -sf fake-harness "$tmp/bin/codex"
ln -sf fake-harness "$tmp/bin/agy"

port="${VESPER_LIVE_PORT:-$((19000 + RANDOM % 1000))}"
export VESPER_LIVE_API_URL="http://127.0.0.1:${port}"
export RUNNER_BACKEND=fake RUNNER_CLAUDE_BIN="$tmp/bin/claude" \
  RUNNER_CODEX_BIN="$tmp/bin/codex" RUNNER_ANTIGRAVITY_BIN="$tmp/bin/agy"

API_ADDR="127.0.0.1:${port}" PUBLIC_URL="$VESPER_LIVE_API_URL" BLOB_DIR="$tmp/blobs" \
  VESPER_NO_SIGNIN=1 "$tmp/bin/vesper" serve >"$tmp/serve.log" 2>&1 &
serve_pid=$!

for _ in $(seq 1 60); do
  curl -sf "${VESPER_LIVE_API_URL}/api/v1/health" >/dev/null && break
  sleep 0.5
done
curl -sf "${VESPER_LIVE_API_URL}/api/v1/health" >/dev/null || { cat "$tmp/serve.log" >&2; exit 1; }

RUNNER_MCP_URL="${VESPER_LIVE_API_URL}/mcp" RUNNER_DATA_DIR="$tmp/runs" \
  FAKE_HARNESS_MODE=chat FAKE_HARNESS_STREAM_DELTAS=1 \
  "$tmp/bin/vesper" runner >"$tmp/runner.log" 2>&1 &
runner_pid=$!

"$@"
