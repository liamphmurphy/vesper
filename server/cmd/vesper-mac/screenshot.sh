# Captures the macOS VM's display to "$1" (relative to the workspace root) and
# prints its size as WIDTHxHEIGHT. Runs as the image's user, started by the
# guest agent.
set -eu
out=$1
agent=/usr/local/libexec/vesper-guest-agent
tcc="/Library/Application Support/com.apple.TCC/TCC.db"

# The guest agent is a LaunchDaemon, outside the login session that owns the
# display, so the capture is started inside that session.
shot() {
  sudo -n launchctl asuser "$(id -u)" sudo -n -u "$(id -un)" /usr/sbin/screencapture -x "$out" 2>/dev/null
}

mkdir -p "$(dirname "$out")"
rm -f "$out"
if ! shot; then
  # First capture in this VM. macOS attributes it to the guest agent, which
  # has no screen-recording grant and nobody to click Allow, so record the
  # grant directly (the image runs without SIP).
  sudo -n sqlite3 "$tcc" "insert or replace into access (service, client, client_type, auth_value, auth_reason, auth_version, flags) values ('kTCCServiceScreenCapture', '$agent', 1, 2, 4, 1, 0)"
  sudo -n killall tccd 2>/dev/null || true
  sleep 1
  # The first granted capture raises a one-time "bypass the window picker"
  # alert over the screen. Take it, dismiss the alert, and capture again.
  shot
  sleep 2
  killall UserNotificationCenter 2>/dev/null || true
  sleep 1
  shot
fi
# screencapture tags the file with extended attributes, which the copy back
# would turn into a ._ file beside it.
xattr -c "$out"
sips -g pixelWidth -g pixelHeight "$out" | awk '/pixel/ { printf "%s%s", sep, $2; sep = "x" } END { print "" }'
