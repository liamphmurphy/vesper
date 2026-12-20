#!/usr/bin/env bash
set -euo pipefail

root="$(cd "$(dirname "$0")/../.." && pwd)"
scratch="$(mktemp -d)"
trap 'rm -rf "$scratch"' EXIT
cd "$root"

xcrun --sdk macosx swiftc -sdk "$(xcrun --sdk macosx --show-sdk-path)" -swift-version 6 -emit-module -emit-object -parse-as-library -module-name VesperAPIRuntime \
    macos/Sources/VesperAPIRuntime/APIRuntime.swift \
    -emit-module-path "$scratch/VesperAPIRuntime.swiftmodule" -o "$scratch/VesperAPIRuntime.o"
xcrun --sdk macosx swiftc -sdk "$(xcrun --sdk macosx --show-sdk-path)" -swift-version 6 -I "$scratch" "$scratch/VesperAPIRuntime.o" \
    ios/VesperCompanion/WispAPI.swift ios/WispWatchShared/WispWatchSnapshot.swift \
    ios/Tests/WispTests.swift -o "$scratch/wisp-tests"
"$scratch/wisp-tests"
