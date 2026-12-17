#!/usr/bin/env bash
# Run as an ordinary user with a disposable session bus and no host display.
set -euo pipefail
bundle="$(realpath "${1:?expected extracted bundle directory}")"
harness="$(realpath "${2:?expected fake-harness binary}")"
if [[ "${3:-}" != --isolated ]]; then
    exec env -i PATH="$PATH" LANG=C.UTF-8 dbus-run-session -- bash "$0" "$bundle" "$harness" --isolated
fi
[[ $UID != 0 && -x "$bundle/bin/vesper-gpui" && -x "$harness" ]]
export HOME
HOME="$(mktemp -d /tmp/vesper-wl.XXXXXXXX)"
cd "$HOME"
cleanup() {
    if [[ -n "${app:-}" ]]; then
        kill "$app" 2>/dev/null || true
        for _ in {1..200}; do
            [[ -e data/postgres/postmaster.pid ]] || break
            sleep .1
        done
    fi
    if [[ -n "${compositor:-}" ]]; then kill "$compositor" 2>/dev/null || true; fi
    rm -rf "$HOME"
}
trap cleanup EXIT
export XDG_RUNTIME_DIR="$HOME/runtime" WLR_BACKENDS=headless WLR_LIBINPUT_NO_DEVICES=1 WLR_RENDERER=pixman
mkdir -m700 "$XDG_RUNTIME_DIR"
"$bundle/install.sh"
desktop-file-validate "$HOME/.local/share/applications/dev.vesper.Desktop.desktop"
binary="$HOME/.local/bin/vesper-gpui"
if DISPLAY=:0 "$binary" >no-display.log 2>&1; then exit 1; fi
grep -q Wayland no-display.log
printf 'xwayland disable\noutput * mode 1440x900\ndefault_border none\n' >sway.conf
sway -c "$HOME/sway.conf" >sway.log 2>&1 &
compositor=$!
shopt -s nullglob
for _ in {1..100}; do
    sockets=("$XDG_RUNTIME_DIR"/sway-ipc*.sock)
    displays=("$XDG_RUNTIME_DIR"/wayland-*)
    [[ -S "${displays[0]:-}" && -n "${sockets[0]:-}" ]] && break
    sleep .1
done
export SWAYSOCK="${sockets[0]}" WAYLAND_DISPLAY="${displays[0]##*/}"
export VESPER_USER_DATA_DIR="$HOME/data" RUNNER_BACKEND=fake
export RUNNER_CLAUDE_BIN="$harness" RUNNER_CODEX_BIN="$harness" RUNNER_AGY_BIN="$harness" FAKE_HARNESS_MODE=chat-read
export VESPER_SCRATCH_SECRETS_KEY
VESPER_SCRATCH_SECRETS_KEY="$(openssl rand -base64 32)"
ctrl() { wtype -s 400 -M ctrl -s 200 -k "$1" -s 200 -m ctrl -s 500; }
for pass in 1 2; do
    "$binary" --local >app.log 2>&1 &
    app=$!
    for _ in {1..180}; do
        kill -0 "$app"
        scopes=(data/gpui/*.workspace)
        [[ -s data/runtime.json && ${#scopes[@]} == 2 ]] && break
        sleep .5
    done
    [[ -s data/runtime.json && ${#scopes[@]} == 2 ]]
    [[ "$(cat data/postgres/PG_VERSION)" == 17 ]]
    sleep 2
    windows="$(swaymsg -t get_tree | jq '[.. | objects | select(.app_id=="dev.vesper.Desktop" and .shell=="xdg_shell")] | length')"
    [[ "$windows" == 1 ]]
    grim "launch$pass.png"
    if [[ "$pass" == 1 ]]; then
        ctrl k
        grim search.png
        if cmp -s launch1.png search.png; then exit 1; fi
        wtype -k Escape
        if "$binary" 'vesper://capture?cmd=run' 2>/dev/null; then exit 1; fi
        "$binary" vesper://mission
        sleep 2
        grim mission.png
        if cmp -s launch1.png mission.png; then exit 1; fi
    else
        first="$(swaymsg -t get_tree | jq '.. | objects | select(.app_id=="dev.vesper.Desktop") | .id')"
        ctrl n
        sleep 3
        [[ "$(swaymsg -t get_tree | jq '[.. | objects | select(.app_id=="dev.vesper.Desktop")] | length')" == 2 ]]
        swaymsg "[con_id=$first] kill" >/dev/null
        sleep 2
        grim single.png
        "$binary" vesper://mission
        sleep 2
        grim activated.png
        if cmp -s single.png activated.png; then exit 1; fi
        server="$bundle/bin/vesper"
        openssl rand -base64 32 >passphrase
        export SECRETS_KEY="$VESPER_SCRATCH_SECRETS_KEY"
        DATABASE_URL="$(jq -er .databaseUrl data/runtime.json)" BLOB_DIR="$HOME/data/blobs" \
            "$server" export -o "$HOME/test.vesper.enc" --password-file "$HOME/passphrase" 2>export.log
        "$server" app-import --inspect --password-file "$HOME/passphrase" "$HOME/test.vesper.enc" >inspect.json
    fi
    ctrl q
    timeout 40 tail --pid="$app" -f /dev/null
    wait "$app"
    app=
    [[ ! -e data/postgres/postmaster.pid && ! -e data/runtime.json ]]
done
"$server" app-import --data-dir "$HOME/restored" --password-file "$HOME/passphrase" "$HOME/test.vesper.enc" >restore.log
test -f restored/postgres/PG_VERSION
# A desktop crash must not orphan the authenticated server or its database.
"$binary" --local >crash.log 2>&1 &
app=$!
for _ in {1..100}; do
    if [[ -s data/runtime.json ]]; then
        endpoint="$(jq -er .url data/runtime.json)"
        status="$(curl --noproxy '*' -s --max-time 1 -o /dev/null -w '%{http_code}' "$endpoint/api/v1/me" || true)"
        [[ "$status" == 401 ]] && break
    fi
    sleep .3
done
[[ "${status:-}" == 401 ]]
kill -KILL "$app"
wait "$app" || [[ $? == 137 ]]
app=
for _ in {1..200}; do
    [[ -e data/postgres/postmaster.pid || -e data/runtime.json ]] || break
    sleep .1
done
[[ ! -e data/postgres/postmaster.pid && ! -e data/runtime.json ]]
echo "Wayland activation, restart, backup, import and crash cleanup passed"
