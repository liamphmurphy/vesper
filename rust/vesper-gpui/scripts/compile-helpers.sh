#!/bin/bash
set -euo pipefail
cd "$(dirname "$0")/.."
bundle="$1"
reader="$bundle/Contents/MacOS/VesperReader"
xcrun swiftc -parse-as-library src/shell/hub/library/Reader.swift -o "$reader"
confirm="$bundle/Contents/MacOS/VesperConfirm"
xcrun swiftc -parse-as-library src/shell/permissions/Confirm.swift -o "$confirm"
# The microphone adapter and its responsible application need a privacy
# description. Keep the original prototype plist and older SDK builds intact.
if [[ $(xcrun --sdk macosx --show-sdk-version | cut -d. -f1) -ge 26 ]]; then
    recorder="$bundle/Contents/MacOS/VesperRecorder"
    # The original on-device diarizer shares its numeric routines with VesperClient.
    ../../scripts/build-rust-apple.sh --macos-only
    config=${VESPER_HELPER_CONFIG:-release}
    plist="$(cd "$bundle/Contents" && pwd)/Info.plist"
    swift build --package-path ../../macos -c "$config" --product VesperRecorder \
        -Xlinker -sectcreate -Xlinker __TEXT -Xlinker __info_plist -Xlinker "$plist"
    cp "$(swift build --package-path ../../macos -c "$config" --show-bin-path)/VesperRecorder" "$recorder"
    helper="$bundle/Contents/MacOS/VesperDictation"
    xcrun swiftc -parse-as-library -target "$(uname -m)-apple-macosx26.0" \
        src/shell/voice/Dictation.swift ../../macos/Sources/VesperRecorder/LiveSpeechRecognizer.swift \
        -Xlinker -sectcreate -Xlinker __TEXT -Xlinker __info_plist -Xlinker "$bundle/Contents/Info.plist" \
        -o "$helper"
fi
