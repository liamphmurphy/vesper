#!/bin/bash
# Offline fixture windows only. Requires a graphics session.
set -euo pipefail
cd "$(dirname "$0")/.."
cargo build --locked --features snapshots
python3 scripts/check-parity.py
out=$(mktemp -d "$PWD/target/design-XXXXXXXX")
echo "Saving native captures in $out"

capture_view() {
    local file="$out/$1.png"
    shift
    # Prevent a managed launch or inherited fixture selector overriding the requested view.
    env -i HOME="$HOME" PATH="$PATH" TMPDIR="${TMPDIR:-/tmp}" LANG=en_US.UTF-8 \
        VESPER_GPUI_REFERENCE="$width" VESPER_GPUI_SNAPSHOT="$file" \
        "${theme[@]}" "$@" target/debug/vesper-gpui
    test -s "$file"
}

for width in study 760; do
    theme=(VESPER_GPUI_MODE=dark)
    if [[ "$width" == 760 ]]; then
        theme=(VESPER_GPUI_MODE=light VESPER_GPUI_LIGHT=1)
    fi
    capture_view "$width-chat" VESPER_GPUI_CARD=release
    for block in flame stacktrace changeset logs cron code-tour estimate decision positions palette gauge annotate ask quiz week workout recipe itinerary briefing statblock initiative handout scene map timeline graph plot sparkline table bash; do
        capture_view "$width-card-$block" VESPER_GPUI_CARD="$block"
    done
    for page in home mission library workflows prs war-room settings scheduled reports recorder learn evals http desktops slides designs calendar canvases artifacts custom-app; do
        capture_view "$width-$page" VESPER_GPUI_PAGE="$page" VESPER_GPUI_DAY=1 VESPER_GPUI_POPULATED=1
    done
done

width=study
theme=(VESPER_GPUI_MODE=dark)
capture_view home-empty VESPER_GPUI_PAGE=home
capture_view split VESPER_GPUI_SPLIT=1
for mode in branch workbench work-log agents-live skill skill-locked learning-module learning-outline new-chat model palette; do
    capture_view "$mode" VESPER_GPUI_MOCK="$mode"
done
for block in math mermaid svg-steps bar stacked-area scatter histogram heatmap calendar-heatmap radar sankey waterfall; do
    capture_view "$block" VESPER_GPUI_CARD="$block"
done
sed -n '/const PANES:/,/^];/p' src/shell/hub/tools/settings.rs |
    sed -nE 's/^[[:space:]]*\("([^"]+)".*/\1/p' |
    while read -r pane; do
        capture_view "settings-$pane" VESPER_GPUI_PAGE=settings VESPER_GPUI_PANE="$pane"
    done
echo "Captured $(find "$out" -name '*.png' | wc -l | tr -d ' ') views in $out"
