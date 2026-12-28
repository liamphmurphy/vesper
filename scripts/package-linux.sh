#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."
[[ "$(uname -s)" == Linux ]] || { echo "Build on Linux." >&2; exit 1; }
profile=release
build=1
client=0
installer=1
stage_dir=""
while (($#)); do
    case "$1" in
        --debug) profile=debug ;;
        --from-build) build=0 ;;
        --client-only) client=1 ;;
        --no-installer) installer=0 ;;
        --stage-dir)
            [[ $# -ge 2 ]] || { echo "Missing path for --stage-dir." >&2; exit 2; }
            stage_dir="$2"
            shift
            ;;
        *) echo "Usage: $0 [--debug] [--from-build] [--client-only] [--no-installer] [--stage-dir DIR]" >&2; exit 2 ;;
    esac
    shift
done
command -v desktop-file-validate >/dev/null 2>&1 || {
    echo "desktop-file-validate not found (install desktop-file-utils)." >&2
    exit 1
}
out="${VESPER_PACKAGE_DIR:-$PWD/.vesper-run}"
mkdir -p "$out"
work="$(mktemp -d "$out/package.XXXXXXXX")"
trap 'rm -rf "$work"' EXIT
name="vesper-linux-$(uname -m)"
if ((client)); then name+="-client"; fi
if [[ -n "$stage_dir" ]]; then
    if [[ -e "$stage_dir" && -n "$(ls -A "$stage_dir" 2>/dev/null || true)" ]]; then
        echo "--stage-dir must be empty or not exist: $stage_dir" >&2
        exit 2
    fi
    mkdir -p "$stage_dir"
    stage="$stage_dir"
else
    stage="$work/$name"
fi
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
install_optional_kvm_bin() {
    local bin_name="$1" src="$2"
    if [[ -z "$src" ]]; then
        return 0
    fi
    if [[ ! -x "$src" ]]; then
        echo "Configured $bin_name binary is not executable: $src" >&2
        exit 1
    fi
    install -Dm755 "$src" "$stage/bin/$bin_name"
    if command -v ldd >/dev/null 2>&1; then
        local ldd_out
        ldd_out="$(ldd "$src" 2>&1 || true)"
        if grep -qE '=> /' <<<"$ldd_out"; then
            echo "warning: bundled $bin_name ($src) is dynamically linked; prefer a static build for portable bundles." >&2
        fi
    fi
}
find_host_virtiofsd() {
    if command -v virtiofsd >/dev/null 2>&1; then
        command -v virtiofsd
        return 0
    fi
    local cand
    for cand in /usr/libexec/virtiofsd /usr/lib/virtiofsd /usr/lib/qemu/virtiofsd; do
        if [[ -x "$cand" ]]; then
            printf '%s\n' "$cand"
            return 0
        fi
    done
    return 1
}
install_binary rust/vesper-gpui vesper-gpui
if ((!client)); then
    install_binary rust vesper
    mkdir -p "$stage/fonts"
    cp -R assets/fonts/. "$stage/fonts/"
    pg_args=()
    if [[ -n "${VESPER_PG_DIR:-}" ]]; then
        pg_args+=(--pg-dir "$VESPER_PG_DIR")
    fi
    bash scripts/bundle-postgres-linux.sh "${pg_args[@]}" "$stage/postgres"
    kvm_ch="${VESPER_CLOUD_HYPERVISOR_BIN:-}"
    kvm_vfs="${VESPER_VIRTIOFSD_BIN:-}"
    if [[ "${VESPER_BUNDLE_KVM:-0}" == "1" ]]; then
        if [[ -z "$kvm_ch" ]]; then
            kvm_ch="$(command -v cloud-hypervisor || true)"
        fi
        if [[ -z "$kvm_vfs" ]]; then
            kvm_vfs="$(find_host_virtiofsd || true)"
        fi
    fi
    install_optional_kvm_bin cloud-hypervisor "$kvm_ch"
    install_optional_kvm_bin virtiofsd "$kvm_vfs"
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
if ((installer)); then
    install -m755 linux/install.sh "$stage/"
fi
if [[ -n "$stage_dir" ]]; then
    echo "$stage"
    exit 0
fi
tar -C "$work" -cf - "$name" | gzip -1 > "$work/bundle.tar.gz"
mv "$work/bundle.tar.gz" "$out/$name.tar.gz"
echo "$out/$name.tar.gz"
