#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."
[[ "$(uname -s)" == Linux ]] || { echo "Build on Linux." >&2; exit 1; }
profile=release
build=1
client=0
for opt in "$@"; do
    case "$opt" in
        --debug) profile=debug ;;
        --from-build) build=0 ;;
        --client-only) client=1 ;;
        *) echo "Usage: $0 [--debug] [--from-build] [--client-only]" >&2; exit 2 ;;
    esac
done
out="${VESPER_PACKAGE_DIR:-$PWD/.vesper-run}"
mkdir -p "$out"
work="$(mktemp -d "$out/package.XXXXXXXX")"
trap 'rm -rf "$work"' EXIT
name="vesper-linux-$(uname -m)"
if ((client)); then name+="-client"; fi
stage="$work/$name"
install_binary() {
    local root="$1" bin="$2" target
    target="${CARGO_TARGET_DIR:-$root/target}"
    if ((build)); then
        local flags=(--manifest-path "$root/Cargo.toml" --locked -p "$bin" --bin "$bin")
        if [[ "$profile" == release ]]; then flags+=(--release); fi
        cargo build "${flags[@]}"
    fi
    install -Dm755 "$target/$profile/$bin" "$stage/bin/$bin"
}
install_binary rust/vesper-gpui vesper-gpui
if ((!client)); then
    install_binary rust vesper
    bash scripts/bundle-postgres-linux.sh "$stage/postgres"
    if [[ -n "${VESPER_IMAGES_DIR:-}" ]]; then
        for file in vmlinux agent-base.erofs agent-base.erofs.sha256; do
            install -Dm644 "$VESPER_IMAGES_DIR/$file" "$stage/images/$file"
        done
        expected="$(awk 'NR==1 {print $1}' "$stage/images/agent-base.erofs.sha256")"
        [[ "$(sha256sum "$stage/images/agent-base.erofs" | cut -d' ' -f1)" == "$expected" ]] ||
            { echo "Guest image checksum mismatch." >&2; exit 1; }
    else
        echo 'No guest images supplied. Local KVM requires separate image provisioning.' >&2
    fi
fi
entry="$stage/share/applications/dev.vesper.Desktop.desktop"
install -Dm644 linux/dev.vesper.Desktop.desktop "$entry"
if ((client)); then
    sed -i -e 's/^Actions=Local;/Actions=/' -e '/^\[Desktop Action Local\]/,/^$/d' "$entry"
fi
desktop-file-validate "$entry"
install -Dm644 assets/logo.svg "$stage/share/icons/hicolor/scalable/apps/dev.vesper.Desktop.svg"
install -m755 linux/install.sh "$stage/"
tar -C "$work" -cf - "$name" | gzip -1 > "$work/bundle.tar.gz"
mv "$work/bundle.tar.gz" "$out/$name.tar.gz"
echo "$out/$name.tar.gz"
