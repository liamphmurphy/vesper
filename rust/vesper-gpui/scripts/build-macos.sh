#!/bin/bash
set -euo pipefail

if [[ $# -ne 0 && ! ( $# -eq 2 && $1 == --features && $2 == snapshots ) ]]; then
    echo "Usage: $0 [--features snapshots]" >&2
    exit 2
fi
if [[ $(uname -s) != Darwin ]]; then
    echo "This bundle requires macOS." >&2
    exit 1
fi

unset CDPATH
cd -P "$(dirname "$0")/.."
target="$PWD/target"
# Profile the same optimized code people actually run. Capture builds use
# a separate path so an automated check cannot replace the daily app.
profile=release
dev="$target/dev"
if [[ $# -ne 0 ]]; then
    profile=debug
    dev="$target/snapshots"
else
    set -- --release
fi
app="$dev/Vesper GPUI.app"
for dir in "$target" "$dev" "$target/$profile" "$app"; do
    if [[ -L "$dir" ]]; then
        echo "Refusing symlink: $dir" >&2
        exit 1
    fi
done

plist=macos/Info.plist
plutil -lint "$plist"
if [[ -e "$app" ]]; then
    expected=$(plutil -extract CFBundleIdentifier raw "$plist")
    existing=$(plutil -extract CFBundleIdentifier raw "$app/Contents/Info.plist")
    if [[ -z "$expected" || "$existing" != "$expected" ]]; then
        echo "Refusing to replace an unrelated bundle at $app" >&2
        exit 1
    fi
fi

env -i HOME="$HOME" USER="$USER" PATH="$PATH" TMPDIR="$TMPDIR" LANG=en_US.UTF-8 \
    cargo +stable build --locked --target-dir "$target" --bin vesper-gpui "$@"

mkdir -p "$dev"
stage=$(mktemp -d "$dev/.bundle.XXXXXXXX")
trap 'rm -rf "$stage"' EXIT
bundle="$stage/Vesper GPUI.app"
mkdir -p "$bundle/Contents/MacOS"
cp "$plist" "$bundle/Contents/Info.plist"
cp "$target/$profile/vesper-gpui" "$bundle/Contents/MacOS/Vesper GPUI"
reader="$bundle/Contents/MacOS/VesperReader"
xcrun swiftc -parse-as-library src/shell/hub/library/Reader.swift -o "$reader"
codesign --force --sign - --timestamp=none "$reader"
confirm="$bundle/Contents/MacOS/VesperConfirm"
xcrun swiftc -parse-as-library src/shell/permissions/Confirm.swift -o "$confirm"
codesign --force --sign - --timestamp=none "$confirm"
# The microphone adapter and its responsible application need a privacy
# description. Keep the original prototype plist and older SDK builds intact.
if [[ $(xcrun --sdk macosx --show-sdk-version | cut -d. -f1) -ge 26 ]]; then
    plutil -insert NSMicrophoneUsageDescription -string \
        "Record a meeting or dictate a chat draft when you start recording." "$bundle/Contents/Info.plist"
    recorder="$bundle/Contents/MacOS/VesperRecorder"
    xcrun swiftc -parse-as-library -target "$(uname -m)-apple-macosx26.0" \
        src/shell/hub/tools/pages/Recorder.swift -Xlinker -sectcreate -Xlinker __TEXT -Xlinker __info_plist \
        -Xlinker "$bundle/Contents/Info.plist" -o "$recorder"
    codesign --force --sign - --timestamp=none "$recorder"
    helper="$bundle/Contents/MacOS/VesperDictation"
    xcrun swiftc -parse-as-library -target "$(uname -m)-apple-macosx26.0" \
        src/shell/voice/Dictation.swift ../../macos/Sources/Vesper/Native/Chat/LiveSpeechRecognizer.swift \
        -Xlinker -sectcreate -Xlinker __TEXT -Xlinker __info_plist -Xlinker "$bundle/Contents/Info.plist" \
        -o "$helper"
    codesign --force --sign - --timestamp=none "$helper"
fi
plutil -lint "$bundle/Contents/Info.plist"
codesign --force --sign - --timestamp=none "$bundle"
codesign --verify --strict --verbose=2 "$bundle"

if [[ -d "$app" ]]; then
    mv "$app" "$stage/previous.app"
fi
mv "$bundle" "$app"
echo "$app"
