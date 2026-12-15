#!/bin/bash
# Compare isolated fixture data. No screen capture or installed app required.
set -euo pipefail
cd "$(dirname "$0")/.."
root="${SWIFT_REFERENCE_ROOT:?Set SWIFT_REFERENCE_ROOT to an absolute path to a clean checkout of 697795fb}"
baseline="$root/macos/.build/gpui-baseline"
output="$PWD/target/comparison"
mkdir -p "$output"
(
    cd "$root"
    scripts/build-rust-apple.sh --macos-only
    cd macos
    VESPER_UI_SNAPSHOT_DIR="$baseline" swift test --filter ChatComposerLayoutTests.wholeWindow
)
./scripts/build-macos.sh --features snapshots
unset VESPER_GPUI_STANDARD
for mode in compact standard; do
    if [[ $mode == standard ]]; then export VESPER_GPUI_STANDARD=1; fi
    for width in 1280 860 760; do
        cp "$baseline/chat-$mode-$width.png" "$output/swift-$mode-$width.png"
        VESPER_GPUI_REFERENCE="$width" VESPER_GPUI_SNAPSHOT="$output/gpui-$mode-$width.png" \
            "target/snapshots/Vesper GPUI.app/Contents/MacOS/Vesper GPUI"
    done
done
echo "Compare matching pairs in $output"
