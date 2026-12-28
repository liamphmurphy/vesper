# Vesper for Linux on Wayland

The Linux preview uses the same GPUI workspace, tabs, composer, Knowledge editor and settings as macOS. GPUI talks directly to the Wayland compositor. A desktop with only an X display cannot launch the app. The optional Qt WebEngine process renders isolated web content.

## Build and install

Build as an ordinary user on the target Linux distribution. Use the pinned Rust toolchain, a C/C++ toolchain, pkg-config, mold, Python 3, desktop-file-utils, and development packages for Wayland, xkbcommon, Fontconfig, FreeType and Vulkan. The runtime needs a Wayland compositor, Vulkan driver, fonts, a private XDG runtime directory and a session bus.

For a connected client (viewer into an existing control plane—no PostgreSQL, Nix, or KVM required), run one of the following from the repository root.

```sh
# Tarball archive
make linux-app
mkdir -p "$HOME/Applications"
tar -C "$HOME/Applications" -xzf ".vesper-run/vesper-linux-$(uname -m)-client.tar.gz"
"$HOME/Applications/vesper-linux-$(uname -m)-client/install.sh"

# Or single-file AppImage (install appimagetool or set APPIMAGETOOL)
make linux-appimage
chmod +x ".vesper-run/Vesper-$(uname -m)-client.AppImage"
".vesper-run/Vesper-$(uname -m)-client.AppImage"
```

Open **Vesper**, enter the server origin and approve the device in the browser. For the extracted tarball, keep the directory in place; the installer registers the launcher, icon and `vesper://` handler for your user and links `~/.local/bin/vesper-gpui`. When another app already owns the scheme, choose Vesper in the desktop's default applications settings.

### Local server

For a full local stack, provide PostgreSQL 17 with its matching libpq, pg_config and pg_trgm (or Nix, or set `VESPER_PG_DIR` to a PostgreSQL 17 prefix), plus file, patchelf and ldd. The packaging script checks a relocated cluster before creating the archive. Install Cloud Hypervisor and virtiofsd on PATH and verify read/write access to `/dev/kvm`. Supply trusted guest images for the target CPU. The image directory must contain `vmlinux`, `agent-base.erofs` and `agent-base.erofs.sha256`.

```sh
VESPER_IMAGES_DIR=/path/to/guest-images make linux-app-local
mkdir -p "$HOME/Applications"
tar -C "$HOME/Applications" -xzf ".vesper-run/vesper-linux-$(uname -m).tar.gz"
"$HOME/Applications/vesper-linux-$(uname -m)/install.sh"
"$HOME/.local/bin/vesper-gpui" --local
```

Without the image directory the archive includes the server, bundled fonts, and PostgreSQL, and guest images must be provisioned separately. Set `VESPER_CLOUD_HYPERVISOR_BIN` / `VESPER_VIRTIOFSD_BIN` (or `VESPER_BUNDLE_KVM=1` to copy from the build host) to bundle static KVM host binaries into `bin/`; `vesper-gpui` and `vesper` check beside their own executable before falling back to `PATH`. The archive relies on system desktop services and libraries. It is distribution and architecture specific.

To build a full local stack single-file AppImage using the same staged layout, install `appimagetool` (or set `APPIMAGETOOL`) and run:

```sh
VESPER_BUNDLE_KVM=1 VESPER_IMAGES_DIR=/path/to/guest-images make linux-appimage-local
chmod +x ".vesper-run/Vesper-$(uname -m).AppImage"
".vesper-run/Vesper-$(uname -m).AppImage" --local
```

Build the AppImage on an older glibc baseline (for example Debian 12 or Ubuntu 22.04) if you plan to run it across distributions, since `postgres/` keeps glibc and `libgcc_s` host-provided and `AppRun` intentionally leaves `LD_LIBRARY_PATH` untouched so Wayland, Vulkan, and portal helpers load host libraries.

Choose **Start local workspace** from the launcher or connection panel. Quit before switching modes. Use the local launcher action again to reopen the local workspace. A normal launch can resume the last remote profile. The app supervises the adjacent `vesper app`, redeems a single-use code on the child's ephemeral loopback origin and restores local tabs by user across port changes. Keep DATABASE_URL, VESPER_NO_SIGNIN and VESPER_COMPANION_ADDR unset. Missing virtualization support leaves remote access available. The desktop never automatically selects an unsandboxed runner.

## Desktop services

| Feature | Requirements and behavior |
| --- | --- |
| Credentials | Install secret-tool and unlock GNOME Keyring or another Secret Service provider. Remote sign-in and drafts stay in memory if the vault is unavailable. A local server requires the original server key. |
| Files and links | Install xdg-desktop-portal and the backend for your compositor. GPUI handles file selection, system appearance and URLs. Library previews pass a read-only descriptor to OpenURI. Inline PDFs need pdfinfo and pdftoppm. |
| Notifications and tray | Install notify-send with action support. Open returns to the relevant chat. Set VESPER_NOTIFICATIONS=0 to disable notifications. A StatusNotifierItem host can activate Vesper or Quick Capture. |
| Capture | Install system Python 3 with dbus-python and PyGObject. Ctrl+Alt+N opens Quick Capture. Ctrl+Alt+S requests a screenshot. Set VESPER_GLOBAL_SHORTCUTS=1 to request desktop-wide bindings for these actions. Ctrl+Alt+W requests one window through ScreenCast and stages a single PipeWire frame. Review attachments in Chat before sending. Continuous display sharing is outside this implementation. |
| Audio and video | Window snapshots need GStreamer, its Python bindings and the PipeWire, video conversion and PNG plugins. Microphone recording uses FFmpeg with PipeWire's PulseAudio service. Playback uses GStreamer with MPEG-4 demuxing, AAC decoding and an audio sink. |
| Embedded content | Install util-linux, system PyQt6, QtTest and Qt WebEngine. The renderer needs unprivileged user and network namespaces. Leave Chromium sandboxing enabled. An unavailable sandbox blocks rendering. Only Custom Apps have a message bridge. |

## Storage, upgrades and recovery

The local server uses `$XDG_DATA_HOME/vesper` (default `~/.local/share/vesper`). Check `logs/postgres.log` there for startup failures. The client stores encrypted snapshots in `$XDG_STATE_HOME/vesper-gpui` (default `~/.local/state/vesper-gpui`). Secret Service holds the server key, client key and saved remote session separately. Keep a secure backup of the original keys. The server export excludes client drafts and keyring entries.

Before upgrading, export while the local stack is running. Set `PASSWORD_FILE` to a private file containing your backup passphrase. Run these commands from the extracted full bundle with shell tracing off.

```sh
(
  set -eu
  umask 077
  data="${XDG_DATA_HOME:-$HOME/.local/share}/vesper"
  SECRETS_KEY="$(secret-tool lookup service dev.vesper.desktop account secrets_key)"
  test -n "$SECRETS_KEY"
  export SECRETS_KEY
  DATABASE_URL="$(jq -er .databaseUrl "$data/runtime.json")" BLOB_DIR="$data/blobs" \
    bin/vesper export --password-file "$PASSWORD_FILE" -o "$HOME/backup.vesper.enc"
  bin/vesper app-import --inspect --password-file "$PASSWORD_FILE" "$HOME/backup.vesper.enc"
)
```

Quit Vesper, check that `postgres/postmaster.pid` has disappeared, extract the new archive into a fresh directory and rerun its installer. Keep the previous installation and backup until the workspace reopens. To check a restore, import to a new directory after quitting.

```sh
restore="$(mktemp -d)"
SECRETS_KEY="$(secret-tool lookup service dev.vesper.desktop account secrets_key)" \
  bin/vesper app-import --data-dir "$restore" --password-file "$PASSWORD_FILE" "$HOME/backup.vesper.enc"
```

## Verification

Run `cargo test --locked --manifest-path rust/vesper-gpui/Cargo.toml --features snapshots` for GPUI and `cargo test --locked --manifest-path rust/Cargo.toml -p vesper-desktop` for the platform services. Use the full archive for the installed-app smoke test. Install Sway, wtype, grim, jq, curl, openssl and dbus-run-session. Run as an ordinary user with a Vulkan driver such as lavapipe.

```sh
cargo build --locked --manifest-path rust/Cargo.toml -p fake-harness
linux/tests/wayland_smoke_test.sh "$HOME/Applications/vesper-linux-$(uname -m)" rust/target/debug/fake-harness
```

The test creates a private home and session bus, disables XWayland, uses normal loopback authentication, and explicitly selects the fake harness in a scratch profile. It checks the installed launcher, Ctrl+K, link validation, activation after closing the first window, restart, encrypted export/import and process cleanup.

Before release, verify a real KVM turn and a paired remote turn including interruption and approval, reconnect, a populated restore and a reboot. Test GNOME and Plasma on physical GPUs with XWayland disabled, KWallet and GNOME Keyring, input methods, file drops, mixed-scale monitors, Orca, portal denial and cancellation, real audio devices and sandboxed Custom Apps. Compare light and dark at 1440 × 900 and 760 × 720 with the same populated Mac workspace, including the narrow Release planning slide.
