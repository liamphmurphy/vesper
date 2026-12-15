#!/bin/bash
# A test-only fixture. Use a private AppModel and never launch the installed app.
set -euo pipefail
cd "$(dirname "$0")/../../.."
scripts/build-rust-apple.sh --macos-only
fixture=macos/Tests/VesperTests/GPUIKnowledgeReferenceTests.swift
if [[ -e "$fixture" || -L "$fixture" ]]; then
    echo "Knowledge fixture path already occupied" >&2
    exit 1
fi
cp rust/vesper-gpui/scripts/GPUIKnowledgeReferenceTests.swift "$fixture"
trap 'rm -f "$fixture"' EXIT
output="$PWD/rust/vesper-gpui/target/comparison"
mkdir -p "$output"
(cd macos && VESPER_UI_SNAPSHOT_DIR="$output" swift test --filter GPUIKnowledgeReferenceTests.wholeWindow)
