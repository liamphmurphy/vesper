#!/usr/bin/env bash
set -euo pipefail

root="$(cd "$(dirname "$0")/../.." && pwd)"
scratch="$(mktemp -d)"
trap 'rm -rf "$scratch"' EXIT
cd "$root"

xcrun --sdk macosx swiftc -sdk "$(xcrun --sdk macosx --show-sdk-path)" -swift-version 6 \
    ios/WispWatchShared/WispWatchSnapshot.swift ios/Tests/WispTests.swift -o "$scratch/wisp-tests"
"$scratch/wisp-tests"
