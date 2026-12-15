#!/bin/bash
# Capture the app's own scene from an isolated upgrade and relaunch.
set -euo pipefail
cd "$(dirname "$0")/.."
cargo +stable build --locked --features snapshots --target-dir "$PWD/target"
base="$PWD/../../macos"
swift build --package-path "$base" --product VesperHost
host="$(cd "$base" && swift build --show-bin-path)/VesperHost"
scratch=$(mktemp -d "$PWD/target/upgrade-XXXXXXXX")
trap 'rm -rf "$scratch"' EXIT
app="$scratch/Vesper.app"
bin="$app/Contents/MacOS"
mkdir -p "$bin" "$scratch/data"
cp "$base/build/Vesper.app/Contents/Info.plist" "$app/Contents/"
ditto "$base/build/Vesper.app/Contents/Resources" "$app/Contents/Resources"
cp "$host" "$bin/"
cp target/debug/vesper-gpui "$bin/Vesper"
codesign --force --sign - --timestamp=none "$app"
port=$(jot -r 1 20000 29000)
key=$(openssl rand -base64 32)
printf '{"tabs":["http://127.0.0.1:%s/knowledge","http://127.0.0.1:%s/library"],"activeIndex":1}\n' "$port" "$port" > "$scratch/data/session.json"
printf '{"native":{"tabs":{"layout":"compact"}}}\n' > "$scratch/data/config.json"
for phase in upgrade relaunch; do
    rm -f "$PWD/target/$phase.png"
    env -i HOME="$HOME" PATH="$PATH" TMPDIR="$TMPDIR" USER="$USER" LANG=en_US.UTF-8 \
        VESPER_USER_DATA_DIR="$scratch/data" VESPER_SCRATCH_PORT="$port" VESPER_APP_DISABLE_RUNNER=1 \
        VESPER_SCRATCH_SECRETS_KEY="$key" VESPER_DEBUG=1 VESPER_BUNDLE_CAPTURE="$PWD/target/$phase.png" "$bin/Vesper" &
    pid=$!
    for i in {1..120}; do
        if ! kill -0 "$pid" 2>/dev/null; then break; fi
        sleep .5
    done
    if kill -0 "$pid" 2>/dev/null; then kill "$pid"; echo "Launch timed out"; exit 1; fi
    wait "$pid"
    test -s "$PWD/target/$phase.png"
    for i in {1..60}; do
        if ! curl -s "http://127.0.0.1:$port/api/v1/health" >/dev/null; then break; fi
        sleep .25
    done
    sleep 1
    if [[ $phase == upgrade ]]; then rm "$scratch/data/session.json"; fi
done
