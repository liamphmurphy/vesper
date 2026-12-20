#!/usr/bin/env bash
# Runs macOS/Xcode gate commands via the `mac` VM bridge when available
# (Linux microVM runners) or directly on the host when running natively on
# macOS without the `mac` bridge CLI.
#
# Usage: scripts/run-mac.sh <command> [args...]
set -euo pipefail

if [[ $# -eq 0 ]]; then
  echo "usage: scripts/run-mac.sh <command> [args...]" >&2
  exit 2
fi

if [[ "${VESPER_FORCE_UNAME_S:-$(uname -s)}" == "Darwin" ]] && ! command -v mac >/dev/null 2>&1; then
  exec "$@"
fi

if command -v mac >/dev/null 2>&1; then
  exec mac "$@"
fi

echo "error: 'mac' bridge CLI not found on PATH and host OS is not Darwin" >&2
exit 127
