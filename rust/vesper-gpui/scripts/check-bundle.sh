#!/bin/bash
# Exercise the actual release bundle with disposable data, including an upgrade
# from a Swift session, a server crash, workspace relaunch and parent death.
set -euo pipefail
cd "$(dirname "$0")/../../.."
bin="$PWD/macos/build/Vesper.app/Contents/MacOS"
codesign --verify --deep --strict "$bin/../.."
scratch=$(mktemp -d)
port=$(jot -r 1 19000 29000)
key=$(openssl rand -base64 32)
app=
trap 'if [[ -n "$app" ]]; then kill "$app" 2>/dev/null || true; fi' EXIT
printf '{"tabs":["http://127.0.0.1:%s/knowledge","http://127.0.0.1:%s/library"],"activeIndex":1}\n' "$port" "$port" > "$scratch/session.json"
printf '{"native":{"tabs":{"layout":"compact"}},"unrelated":"preserved"}\n' > "$scratch/config.json"
before=$(shasum "$scratch"/{session,config}.json)
start() {
    env -i HOME="$HOME" PATH="$PATH" TMPDIR="$TMPDIR" USER="$USER" LANG=en_US.UTF-8 \
        VESPER_USER_DATA_DIR="$scratch" VESPER_SCRATCH_PORT="$port" VESPER_APP_DISABLE_RUNNER=1 \
        VESPER_SCRATCH_SECRETS_KEY="$key" "$bin/Vesper" > "$scratch/ui.log" 2>&1 &
    app=$!
    for i in {1..120}; do
        kill -0 "$app"
        if curl -fsS "http://127.0.0.1:$port/api/v1/health" >/dev/null 2>&1 &&
           compgen -G "$scratch/gpui/*.workspace" >/dev/null; then
            echo "Connected and saved a workspace."
            return
        fi
        sleep .5
    done
    echo "Timed out. Inspect $scratch"
    exit 1
}
stop() {
    local host
    host=$(pgrep -P "$app" -x VesperHost)
    if [[ "$1" == "quit" ]]; then
        swift -e "import AppKit; guard NSRunningApplication(processIdentifier: $app)?.terminate() == true else {exit(1)}"
    else
        kill -KILL "$app"
    fi
    for i in {1..80}; do
        if ! kill -0 "$app" 2>/dev/null; then break; fi
        sleep .25
    done
    if kill -0 "$app" 2>/dev/null; then echo "App did not stop after $1"; exit 1; fi
    wait "$app" || [[ "$1" == "crash" ]]
    app=
    for i in {1..80}; do
        if ! kill -0 "$host" 2>/dev/null && ! curl -s "http://127.0.0.1:$port/api/v1/health" >/dev/null; then
            echo "Host stopped after $1."
            return
        fi
        sleep .25
    done
    exit 1
}
echo "Disposable upgrade in $scratch on $port"
start

capture() {
    if [[ -z "${CAPTURE_BUNDLE:-}" ]]; then return; fi
    local id
    id=$(swift -e "import CoreGraphics
    let rows = CGWindowListCopyWindowInfo([.optionOnScreenOnly], kCGNullWindowID) as! [[String:Any]]
    for row in rows where row[\"kCGWindowOwnerPID\"] as? Int == $app && row[\"kCGWindowLayer\"] as? Int == 0 {
        print(row[\"kCGWindowNumber\"] as! Int); break
    }")
    [[ -n "$id" ]] && screencapture -x -l "$id" "rust/vesper-gpui/target/bundle-$1.png" || echo "Window capture unavailable."
}
capture upgrade
host=$(pgrep -P "$app" -x VesperHost)
server=$(pgrep -P "$host" -x vesper)
kill -TERM "$server"
for i in {1..120}; do
    if [[ "$(pgrep -P "$host" -x vesper || true)" != "$server" ]] && curl -fsS "http://127.0.0.1:$port/api/v1/health" >/dev/null 2>&1; then break; fi
    sleep .5
done
replacement=$(pgrep -P "$host" -x vesper)
[[ -n "$replacement" && "$replacement" != "$server" ]]
curl -fsS "http://127.0.0.1:$port/api/v1/health" >/dev/null
sleep 2
capture reconnect
stop quit
start
sleep 2
capture relaunch
stop crash
[[ "$before" == "$(shasum "$scratch"/{session,config}.json)" ]]
rm -rf "$scratch"
echo "Verified upgrade, automatic server restart, relaunch, shutdown and crash cleanup."
