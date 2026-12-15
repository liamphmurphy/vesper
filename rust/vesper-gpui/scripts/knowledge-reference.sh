#!/bin/bash
# A test-only fixture. Use a private AppModel and never launch the installed app.
set -euo pipefail
here="$(cd "$(dirname "$0")/.." && pwd)"
cd "${SWIFT_REFERENCE_ROOT:?Set SWIFT_REFERENCE_ROOT to an absolute path to a clean checkout of 697795fb}"
scripts/build-rust-apple.sh --macos-only
fixture=macos/Tests/VesperTests/GPUIKnowledgeReferenceTests.swift
if [[ -e "$fixture" || -L "$fixture" ]]; then
    echo "Knowledge fixture path already occupied" >&2
    exit 1
fi
cp "$here/scripts/GPUIKnowledgeReferenceTests.swift" "$fixture"
trap 'rm -f "$fixture"' EXIT
output="$here/target/comparison"
mkdir -p "$output"
(cd macos && VESPER_UI_SNAPSHOT_DIR="$output" swift test --filter GPUIKnowledgeReferenceTests.wholeWindow)
