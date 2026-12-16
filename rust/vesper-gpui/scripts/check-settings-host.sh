#!/bin/bash
# Build VesperHost and stage the GPUI test executable next to it, without installing an app.
set -euo pipefail
cd "$(dirname "$0")/.."
mac="$PWD/../../macos"
swift build --package-path "$mac" --product VesperHost
host="$(swift build --package-path "$mac" --show-bin-path)/VesperHost"
scratch=$(mktemp -d "${TMPDIR:-/tmp}/vesper-settings-XXXXXXXX")
trap 'rm -rf "$scratch"' EXIT
bin="$scratch/Vesper.app/Contents/MacOS"
mkdir -p "$bin" "$scratch/data"
test_bin=$(cargo test --locked --features snapshots --no-run --message-format=json | python3 -c '
import json, sys
for line in sys.stdin:
    item = json.loads(line)
    if item.get("executable") and item["profile"]["test"] and item["target"]["name"] == "vesper-gpui":
        print(item["executable"])
')
cp "$host" "$bin/VesperHost"
cp "$test_bin" "$bin/Vesper"
env -i HOME="$HOME" USER="$USER" PATH="$PATH" TMPDIR="$scratch" \
    VESPER_USER_DATA_DIR="$scratch/data" VESPER_DEV_BASE_URL=http://127.0.0.1:1 \
    VESPER_DEV_SESSION_TOKEN=temporary-session \
    "$bin/Vesper" --ignored --exact shell::host::tests::staged_host_round_trip
