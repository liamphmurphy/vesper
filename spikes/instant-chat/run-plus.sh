#!/bin/bash
# Explicitly live. Run from the repository root on a Mac with Apple Intelligence.
set -euo pipefail
umask 077
: "${TEST_DATABASE_URL:?Set a disposable Postgres URL}"
out="${1:?Pass a new output directory for the live samples}"
mkdir "$out"
scratch="$(mktemp -d)"
cleanup() {
    if [[ -n "${bridge_pid:-}" ]]; then
        kill "$bridge_pid" 2>/dev/null || true
        wait "$bridge_pid" 2>/dev/null || true
    fi
    rm -rf "$scratch"
}
trap cleanup EXIT

cargo build --locked --manifest-path rust/Cargo.toml -p vesper --bin vesper \
    --message-format=json > "$scratch/cli.jsonl"
cargo test --locked --manifest-path rust/Cargo.toml -p vesper --bin vesper \
    --no-run --message-format=json > "$scratch/build.jsonl"
executable() {
    python3 - "$1" <<'PY'
import json, sys
for line in open(sys.argv[1]):
    message = json.loads(line)
    if message.get("executable") and message["target"]["name"] == "vesper":
        print(message["executable"])
        break
else:
    sys.exit("Missing vesper executable")
PY
}
binary="$(executable "$scratch/build.jsonl")"
# Compile just the bridge and its security helper in a single module.
sed '/^import VesperCore$/d' macos/Sources/VesperHost/AppleFoundationBridge.swift > "$scratch/Bridge.swift"
cat > "$scratch/Standalone.swift" <<'SWIFT'
import Foundation
@main
struct TestBridge {
    @MainActor static func main() async throws {
        let bridge = AppleFoundationBridge(port: UInt16(CommandLine.arguments[1])!)
        guard await bridge.startAndWait() else {
            print(bridge.availabilityReason ?? "Apple model unavailable")
            exit(1)
        }
        try bridge.authToken.write(toFile: CommandLine.arguments[2], atomically: true, encoding: .utf8)
        try await Task.sleep(for: .seconds(3600))
        bridge.stop()
    }
}
SWIFT
swiftc -parse-as-library "$scratch/Standalone.swift" "$scratch/Bridge.swift" \
    macos/Sources/VesperCore/Native/LocalModels/AppleFoundationBridgeSecurity.swift -o "$scratch/bridge"
SPIKE_LOCAL_PORT="$(python3 -c 'import socket; s = socket.socket(); s.bind(("127.0.0.1", 0)); print(s.getsockname()[1])')"
export SPIKE_LOCAL_PORT
"$scratch/bridge" "$SPIKE_LOCAL_PORT" "$scratch/token" &
bridge_pid=$!
for _ in {1..100}; do
    [[ -s "$scratch/token" ]] && break
    sleep 0.1
done
[[ -s "$scratch/token" ]] || { echo "Bridge did not start" >&2; exit 1; }
# The test strips inherited secrets. Give only local-harness the fresh loopback token.
ln -s "$(executable "$scratch/cli.jsonl")" "$scratch/cli"
cat > "$scratch/vesper" <<'SH'
#!/bin/sh
set -eu
[ "$1" = local-harness ] || exit 2
here="$(dirname "$0")"
VESPER_LOCAL_API_KEY="$(cat "$here/token")"
export VESPER_LOCAL_API_KEY
exec "$here/cli" "$@"
SH
chmod 700 "$scratch/vesper"
export PATH="$scratch:$PATH"
for group in main quick repeat abandon; do
    python3 spikes/instant-chat/plus.py "$binary" "$group" "$out/$group.csv"
done
swift spikes/instant-chat/apple.swift > "$out/apple.csv"
python3 -B spikes/instant-chat/summarize.py "$out"
