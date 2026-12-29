#!/usr/bin/env bash
# Regression test for viewer-only Linux packaging (tarball and AppImage).
# Verifies Make target wiring everywhere, and on Linux proves --client-only
# succeeds without PostgreSQL, Nix, patchelf, or the vesper server binary.
set -euo pipefail

repo_root="$(cd "$(dirname "$0")/../.." && pwd)"
cd "$repo_root"

assert_make_recipe() {
    local target="$1" expected="$2"
    local out
    out="$(make -s -n "$target")"
    if [[ "$out" != "$expected" ]]; then
        echo "unexpected recipe for make $target: got '$out', expected '$expected'" >&2
        exit 1
    fi
}

assert_make_recipe linux-app "./scripts/package-linux.sh --client-only"
assert_make_recipe linux-app-local "./scripts/package-linux.sh"
assert_make_recipe linux-appimage "./scripts/package-linux-appimage.sh --client-only"
assert_make_recipe linux-appimage-local "./scripts/package-linux-appimage.sh"

mac_dmg_out="$(make -s -n mac-dmg)"
mac_dmg_local_out="$(make -s -n mac-dmg-local)"
macos_dmg_out="$(make -C macos -s -n dmg)"
macos_dmg_local_out="$(make -C macos -s -n dmg-local)"
macos_dmg_all_out="$(make -C macos -s -n dmg-all)"

grep -q -- "-C macos dmg" <<<"$mac_dmg_out"
grep -q -- "-C macos dmg-local" <<<"$mac_dmg_local_out"
grep -q -- "./scripts/build-app.sh --client-only" <<<"$macos_dmg_out"
grep -q -- "Vesper-arm64-client.dmg" <<<"$macos_dmg_out"
grep -q -- "^./scripts/build-app.sh$" <<<"$macos_dmg_local_out"
grep -q -- "Vesper-arm64.dmg" <<<"$macos_dmg_local_out"
grep -q -- "./scripts/build-app.sh --client-only" <<<"$macos_dmg_all_out"
grep -q -- "./scripts/build-app.sh --from-build" <<<"$macos_dmg_all_out"

bash -n scripts/package-linux.sh scripts/package-linux-appimage.sh macos/scripts/build-app.sh scripts/mac-release-local.sh rust/vesper-gpui/scripts/compile-helpers.sh deploy/microvm/build-images.sh deploy/docker/smoke-test.sh deploy/charts/kind-e2e.sh

if [[ "$(uname -s)" != Linux ]]; then
    echo "Make target and syntax checks passed (Linux staging checks skipped on $(uname -s))."
    exit 0
fi

work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT

target_dir="$work/target"
mkdir -p "$target_dir/release"
cat > "$target_dir/release/vesper-gpui" <<'EOF'
#!/bin/sh
echo "stub vesper-gpui"
EOF
chmod 0755 "$target_dir/release/vesper-gpui"

# Poison tools that must never be invoked during a viewer-only build.
poison_bin="$work/poison-bin"
mkdir -p "$poison_bin"
for tool in nix postgres pg_config patchelf cargo; do
    cat > "$poison_bin/$tool" <<EOF
#!/bin/sh
echo "unexpected invocation of $tool during --client-only packaging" >&2
exit 99
EOF
    chmod 0755 "$poison_bin/$tool"
done

if ! command -v desktop-file-validate >/dev/null 2>&1; then
    cat > "$poison_bin/desktop-file-validate" <<'EOF'
#!/bin/sh
set -eu
grep -q '^\[Desktop Entry\]$' "$1"
EOF
    chmod 0755 "$poison_bin/desktop-file-validate"
fi

# Stub appimagetool that verifies the staged AppDir before emitting a file.
fake_appimagetool="$work/appimagetool"
cat > "$fake_appimagetool" <<'EOF'
#!/usr/bin/env bash
set -euo pipefail
if [[ "${1:-}" == "--no-appstream" ]]; then
    shift
fi
appdir="$1"
out="$2"

[[ -x "$appdir/AppRun" ]] || { echo "missing AppRun" >&2; exit 1; }
[[ -x "$appdir/bin/vesper-gpui" ]] || { echo "missing bin/vesper-gpui" >&2; exit 1; }
[[ -f "$appdir/dev.vesper.Desktop.desktop" ]] || { echo "missing root desktop file" >&2; exit 1; }
[[ -f "$appdir/dev.vesper.Desktop.svg" ]] || { echo "missing root icon" >&2; exit 1; }
[[ -L "$appdir/.DirIcon" ]] || { echo "missing .DirIcon symlink" >&2; exit 1; }

for forbidden in bin/vesper postgres fonts install.sh; do
    if [[ -e "$appdir/$forbidden" ]]; then
        echo "unexpected $forbidden in client-only AppDir" >&2
        exit 1
    fi
done

grep -q '^Actions=Capture;$' "$appdir/dev.vesper.Desktop.desktop"
grep -q '^\[Desktop Action Capture\]$' "$appdir/dev.vesper.Desktop.desktop"
if grep -q 'Desktop Action Local' "$appdir/dev.vesper.Desktop.desktop"; then
    echo "client-only AppDir desktop entry still contains Desktop Action Local" >&2
    exit 1
fi

printf '#!/bin/sh\necho stub-appimage\n' > "$out"
chmod 0755 "$out"
EOF
chmod 0755 "$fake_appimagetool"

pkg_out="$work/out"
arch="$(uname -m)"

# 1. Viewer-only AppImage succeeds without PostgreSQL, Nix, patchelf, or cargo.
appimage_path="$(
    PATH="$poison_bin:$PATH" \
    CARGO_TARGET_DIR="$target_dir" \
    VESPER_PACKAGE_DIR="$pkg_out" \
    APPIMAGETOOL="$fake_appimagetool" \
    ./scripts/package-linux-appimage.sh --from-build --client-only
)"
[[ "$appimage_path" == "$pkg_out/Vesper-${arch}-client.AppImage" ]]
[[ -x "$appimage_path" ]]

# 2. Viewer-only tarball includes install.sh and omits server/postgres/fonts.
tar_path="$(
    PATH="$poison_bin:$PATH" \
    CARGO_TARGET_DIR="$target_dir" \
    VESPER_PACKAGE_DIR="$pkg_out" \
    ./scripts/package-linux.sh --from-build --client-only
)"
[[ "$tar_path" == "$pkg_out/vesper-linux-${arch}-client.tar.gz" ]]
tar_list="$(tar -tzf "$tar_path")"
grep -q "/bin/vesper-gpui$" <<<"$tar_list"
grep -q "/install.sh$" <<<"$tar_list"
for forbidden in "/bin/vesper$" "/postgres/" "/fonts/"; do
    if grep -qE "$forbidden" <<<"$tar_list"; then
        echo "unexpected entry matching $forbidden in client-only tarball" >&2
        exit 1
    fi
done

# 3. Missing desktop-file-validate fails before invoking cargo.
no_validate_bin="$work/no-validate-bin"
mkdir -p "$no_validate_bin"
for cmd in bash uname mktemp rm mkdir dirname; do
    ln -s "$(command -v "$cmd")" "$no_validate_bin/$cmd"
done
cp "$poison_bin/cargo" "$no_validate_bin/cargo"
set +e
no_validate_out="$(
    PATH="$no_validate_bin" \
    CARGO_TARGET_DIR="$target_dir" \
    VESPER_PACKAGE_DIR="$pkg_out" \
    ./scripts/package-linux.sh --client-only 2>&1
)"
no_validate_rc=$?
set -e
if [[ "$no_validate_rc" -ne 1 ]]; then
    echo "expected exit 1 when desktop-file-validate is missing, got $no_validate_rc: $no_validate_out" >&2
    exit 1
fi
grep -q "desktop-file-validate not found" <<<"$no_validate_out"

echo "Linux client-only packaging tests passed"
