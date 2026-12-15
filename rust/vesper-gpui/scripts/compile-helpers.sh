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
    xcrun swiftc -parse-as-library -target "$(uname -m)-apple-macosx26.0" \
        src/shell/hub/tools/pages/Recorder.swift -Xlinker -sectcreate -Xlinker __TEXT -Xlinker __info_plist \
        -Xlinker "$bundle/Contents/Info.plist" -o "$recorder"
    helper="$bundle/Contents/MacOS/VesperDictation"
    xcrun swiftc -parse-as-library -target "$(uname -m)-apple-macosx26.0" \
        src/shell/voice/Dictation.swift src/shell/voice/LiveSpeechRecognizer.swift \
        -Xlinker -sectcreate -Xlinker __TEXT -Xlinker __info_plist -Xlinker "$bundle/Contents/Info.plist" \
        -o "$helper"
fi
