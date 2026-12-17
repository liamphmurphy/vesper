#!/usr/bin/env bash
# Register this extracted directory. Keep binaries and their resources together.
set -euo pipefail
cd "$(dirname "$0")"
prefix="${XDG_DATA_HOME:-$HOME/.local/share}"
id=dev.vesper.Desktop
bin="$PWD/bin/vesper-gpui"
[[ -x "$bin" ]] || exit 1
install -Dm644 "share/icons/hicolor/scalable/apps/$id.svg" "$prefix/icons/hicolor/scalable/apps/$id.svg"
mkdir -p "$HOME/.local/bin" "$prefix/applications"
link="$HOME/.local/bin/vesper-gpui"
if [[ -e "$link" && ! -L "$link" ]]; then
    echo "Move $link out of the way before installing." >&2
    exit 1
fi
ln -sfnT "$bin" "$link"
# Desktop launches need an absolute executable even when ~/.local/bin is off PATH.
python3 - "share/applications/$id.desktop" "$prefix/applications/$id.desktop" "$bin" <<'PY'
import pathlib, sys
src, dest, binary = sys.argv[1:]
if any(c in binary for c in '\r\n'):
    raise ValueError("Unsupported path")
binary = "".join(("\\" if c in '"`$\\' else "") + c for c in binary)
binary = binary.replace("\\", "\\\\").replace("%", "%%")
pathlib.Path(dest).write_text(pathlib.Path(src).read_text().replace("Exec=vesper-gpui", f'Exec="{binary}"'))
PY
if command -v update-desktop-database >/dev/null; then
    update-desktop-database "$prefix/applications"
fi
echo "Registered Vesper at $bin"
