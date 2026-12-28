#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."
[[ "$(uname -s)" == Linux ]] || { echo "Build on Linux." >&2; exit 1; }

client=0
pkg_args=()
for opt in "$@"; do
    case "$opt" in
        --debug|--from-build) pkg_args+=("$opt") ;;
        --client-only) client=1; pkg_args+=("$opt") ;;
        *) echo "Usage: $0 [--debug] [--from-build] [--client-only]" >&2; exit 2 ;;
    esac
done

appimagetool="${APPIMAGETOOL:-}"
if [[ -z "$appimagetool" ]]; then
    appimagetool="$(command -v appimagetool || true)"
fi
if [[ -z "$appimagetool" || ! -x "$appimagetool" ]]; then
    echo "appimagetool not found (install appimagetool or set APPIMAGETOOL=/path/to/appimagetool)." >&2
    exit 1
fi

out="${VESPER_PACKAGE_DIR:-$PWD/.vesper-run}"
mkdir -p "$out"
work="$(mktemp -d "$out/appimage.XXXXXXXX")"
trap 'rm -rf "$work"' EXIT

arch="$(uname -m)"
artifact="Vesper-${arch}.AppImage"
if ((client)); then
    artifact="Vesper-${arch}-client.AppImage"
fi

appdir="$work/Vesper.AppDir"
bash scripts/package-linux.sh --stage-dir "$appdir" --no-installer "${pkg_args[@]}" >/dev/null

cat > "$appdir/AppRun" <<'EOF'
#!/bin/sh
set -eu
APPDIR="${APPDIR:-$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)}"
# Keep LD_LIBRARY_PATH clean: bundled postgres/ uses $ORIGIN RPATH, while host
# Wayland/Vulkan drivers, portals, and PyQt6 helpers must load host libraries.
exec "$APPDIR/bin/vesper-gpui" "$@"
EOF
chmod 0755 "$appdir/AppRun"

install -Dm644 "$appdir/share/applications/dev.vesper.Desktop.desktop" "$appdir/dev.vesper.Desktop.desktop"
install -Dm644 "$appdir/share/icons/hicolor/scalable/apps/dev.vesper.Desktop.svg" "$appdir/dev.vesper.Desktop.svg"
ln -sfn dev.vesper.Desktop.svg "$appdir/.DirIcon"

ARCH="$arch" "$appimagetool" --no-appstream "$appdir" "$work/$artifact"
chmod 0755 "$work/$artifact"
mv "$work/$artifact" "$out/$artifact"
echo "$out/$artifact"
