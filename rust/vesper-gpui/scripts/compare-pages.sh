#!/bin/bash
set -euo pipefail
cd "$(dirname "$0")/.."
mkdir -p target/comparison
unset VESPER_GPUI_STANDARD
for mode in compact standard; do
    if [[ $mode == standard ]]; then export VESPER_GPUI_STANDARD=1; fi
    for width in 1280 760 860; do
        for page in home mission library workflows prs war-room settings scheduled reports recorder learn evals http desktops slides designs calendar canvases artifacts; do
            VESPER_GPUI_REFERENCE="$width" VESPER_GPUI_PAGE="$page" \
            VESPER_GPUI_SNAPSHOT="target/comparison/gpui-$page-$mode-$width.png" \
                target/debug/vesper-gpui
        done
    done
done
