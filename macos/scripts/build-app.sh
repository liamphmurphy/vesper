#!/usr/bin/env bash
# Assembles and signs macos/build/Vesper.app (docs/dev/native-mac-app.md, "Processes and files").
#
#   make mac-app                 rebuild stale VM images, build Vesper.app, and install to /Applications
#   make mac-dmg                 build viewer-only Vesper-arm64-client.dmg (no Postgres, Nix, or VM images)
#   make mac-dmg-local           build full local stack Vesper-arm64.dmg
#   SKIP_STAGE=1 make mac-app    reuse macos/staged as it is
#
# Usage: build-app.sh [--client-only] [--from-build]
#
# Environment:
#   VESPER_CODESIGN_IDENTITY     a code-signing identity (see macos/README.md); default "-" (ad hoc)
#   VESPER_HARDENED_RUNTIME      1 to enable --options runtime (default: 1 for Developer ID, else 0)
#   VESPER_CODESIGN_TIMESTAMP    1 to pass --timestamp (default: 1 for Developer ID, else 0)
#   VESPER_PROVISIONING_PROFILE  optional .provisionprofile for Vesper.app (enables Data Protection Keychain)
#   SKIP_STAGE=1                 don't run scripts/stage-mac-resources.sh
set -euo pipefail

client_only=0
from_build=0
while (($#)); do
  case "$1" in
    --client-only) client_only=1 ;;
    --from-build) from_build=1 ;;
    *) echo "Usage: $0 [--client-only] [--from-build]" >&2; exit 2 ;;
  esac
  shift
done

script_dir="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
macos_dir="$(cd "${script_dir}/.." && pwd)"
repo_root="$(cd "${macos_dir}/.." && pwd)"
res_src="${macos_dir}/staged"
out_dir="${macos_dir}/build"
app="${out_dir}/Vesper.app"
contents="${app}/Contents"
identity="${VESPER_CODESIGN_IDENTITY:--}"
vz_entitlements="${repo_root}/deploy/microvm/vz.entitlements"
app_entitlements="${macos_dir}/Resources/Vesper.entitlements"
provisioning_profile="${VESPER_PROVISIONING_PROFILE:-}"

is_developer_id=0
if [[ "${identity}" == "Developer ID "* ]]; then
  is_developer_id=1
fi
hardened_runtime="${VESPER_HARDENED_RUNTIME:-${is_developer_id}}"
codesign_timestamp="${VESPER_CODESIGN_TIMESTAMP:-${is_developer_id}}"

tmp_paths=()
cleanup() {
  local rc=$?
  for p in "${tmp_paths[@]+"${tmp_paths[@]}"}"; do
    [[ -n "${p}" && -e "${p}" ]] && rm -rf "${p}"
  done
  return "${rc}"
}
trap cleanup EXIT

log() { printf '==> %s\n' "$*"; }

if (( !client_only )); then
  [[ -f "${vz_entitlements}" ]] || { echo "Missing ${vz_entitlements}" >&2; exit 1; }
fi
[[ -f "${app_entitlements}" ]] || { echo "Missing ${app_entitlements}" >&2; exit 1; }
if [[ -n "${provisioning_profile}" ]]; then
  [[ -f "${provisioning_profile}" ]] || { echo "Missing provisioning profile: ${provisioning_profile}" >&2; exit 1; }
fi

# 1. The GPUI executable and its native service host.
desktop="${repo_root}/rust/vesper-gpui"
if (( !from_build )); then
  (cd "$desktop" && cargo build --locked --release --target-dir "$desktop/target" --bin vesper-gpui)
  "${repo_root}/scripts/build-rust-apple.sh" --macos-only
  log "swift build -c release"
  (cd "${macos_dir}" && swift build -c release --product VesperHost)
fi
[[ -x "$desktop/target/release/vesper-gpui" ]] || { echo "Missing $desktop/target/release/vesper-gpui" >&2; exit 1; }
bin_dir="$(cd "${macos_dir}" && swift build -c release --show-bin-path)"
[[ -x "${bin_dir}/VesperHost" ]] || { echo "Missing ${bin_dir}/VesperHost" >&2; exit 1; }
# VesperCore's resources (Shiki for code blocks; CodeHighlighter.bundledScript finds them in Resources).
core_bundle="${bin_dir}/Vesper_VesperCore.bundle"
[[ -d "${core_bundle}" ]] || { echo "Missing ${core_bundle}" >&2; exit 1; }
# SwiftMath's font (Latin Modern Math) for chat math; its Bundle.module looks in Resources too.
math_bundle="${bin_dir}/Vesper_SwiftMath.bundle"
[[ -d "${math_bundle}" ]] || { echo "Missing ${math_bundle}" >&2; exit 1; }

# 2. Local stack resources (bin/vesper, postgres, fonts, images) — omitted for viewer-only builds.
if (( !client_only )); then
  if [[ "${SKIP_STAGE:-}" != "1" ]]; then
    log "staging resources"
    bash "${repo_root}/scripts/stage-mac-resources.sh"
  else
    log "SKIP_STAGE=1: reusing ${res_src}"
  fi
  for sub in bin postgres fonts images; do
    [[ -d "${res_src}/${sub}" ]] || { echo "Missing ${res_src}/${sub} (run without SKIP_STAGE=1)" >&2; exit 1; }
  done
  [[ -x "${res_src}/bin/vesper" ]] || { echo "Missing ${res_src}/bin/vesper" >&2; exit 1; }
fi

# 3. Assemble the bundle.
log "assembling ${app}"
rm -rf "${app}"
mkdir -p "${contents}/MacOS" "${contents}/Resources/tray"
cp "$desktop/target/release/vesper-gpui" "${contents}/MacOS/Vesper"
cp "${bin_dir}/VesperHost" "${contents}/MacOS/VesperHost"
chmod 0755 "${contents}/MacOS/Vesper"
ditto "${core_bundle}" "${contents}/Resources/Vesper_VesperCore.bundle"
ditto "${math_bundle}" "${contents}/Resources/Vesper_SwiftMath.bundle"
if (( !client_only )); then
  for sub in bin postgres fonts images; do
    ditto "${res_src}/${sub}" "${contents}/Resources/${sub}"
  done
fi
cp "${macos_dir}/Resources/AppIcon.icns" "${contents}/Resources/AppIcon.icns"
cp "${macos_dir}/Resources/tray/"*.png "${contents}/Resources/tray/"

version="$(tr -d '[:space:]' < "${repo_root}/VERSION")"
build="$(git -C "${repo_root}" rev-list --count HEAD 2>/dev/null || echo 1)"
sed -e "s/@VERSION@/${version}/g" -e "s/@BUILD@/${build}/g" "${macos_dir}/Resources/Info.plist" > "${contents}/Info.plist"
plutil -lint "${contents}/Info.plist" >/dev/null
bash "$desktop/scripts/compile-helpers.sh" "${app}"
printf 'APPL????' > "${contents}/PkgInfo"

# 5. Optional provisioning profile (enables macOS Data Protection Keychain).
effective_app_entitlements="${app_entitlements}"
if [[ -n "${provisioning_profile}" ]]; then
  log "embedding provisioning profile"
  cp "${provisioning_profile}" "${contents}/embedded.provisionprofile"
  profile_plist="$(mktemp -t vesper-profile.XXXXXX.plist)"
  merged_entitlements="$(mktemp -t vesper-entitlements.XXXXXX.plist)"
  tmp_paths+=("${profile_plist}" "${merged_entitlements}")
  security cms -D -i "${provisioning_profile}" > "${profile_plist}"
  cp "${app_entitlements}" "${merged_entitlements}"

  pb="/usr/libexec/PlistBuddy"
  app_id="$("${pb}" -c 'Print :Entitlements:com.apple.application-identifier' "${profile_plist}" 2>/dev/null || true)"
  if [[ -n "${app_id}" ]]; then
    "${pb}" -c "Add :com.apple.application-identifier string ${app_id}" "${merged_entitlements}"
  fi
  team_id="$("${pb}" -c 'Print :Entitlements:com.apple.developer.team-identifier' "${profile_plist}" 2>/dev/null || true)"
  if [[ -n "${team_id}" ]]; then
    "${pb}" -c "Add :com.apple.developer.team-identifier string ${team_id}" "${merged_entitlements}"
  fi
  idx=0
  while group="$("${pb}" -c "Print :Entitlements:keychain-access-groups:${idx}" "${profile_plist}" 2>/dev/null)"; do
    if [[ "${idx}" -eq 0 ]]; then
      "${pb}" -c 'Add :keychain-access-groups array' "${merged_entitlements}"
    fi
    "${pb}" -c "Add :keychain-access-groups:${idx} string ${group}" "${merged_entitlements}"
    idx=$((idx + 1))
  done
  plutil -lint "${merged_entitlements}" >/dev/null
  effective_app_entitlements="${merged_entitlements}"
fi

# 5. Sign inside-out: every Mach-O under postgres, then
#    bin/vesper with the Virtualization entitlement, then helper binaries and
#    resource bundles, then Vesper.app (no --deep, so inner binaries keep their
#    own entitlements).
sign_flags=(--force --sign "${identity}")
if [[ "${codesign_timestamp}" == "1" ]]; then
  sign_flags+=(--timestamp)
else
  sign_flags+=(--timestamp=none)
fi
run_codesign() {
  local out rc=0
  out="$(codesign "$@" 2>&1)" || rc=$?
  if [[ -n "${out}" ]]; then
    printf '%s\n' "${out}" | grep -v 'replacing existing signature' >&2 || true
  fi
  return "${rc}"
}
sign_macho() {
  local flags=("${sign_flags[@]}")
  if [[ "${hardened_runtime}" == "1" ]]; then
    flags+=(--options runtime)
  fi
  run_codesign "${flags[@]}" "$@"
}
sign_bundle() {
  local bundle="$1"
  # SwiftPM's native (llbuild) backend (Xcode 26 / macos-26 CI) emits flat
  # resource .bundle directories without an Info.plist, which codesign rejects
  # ("bundle format unrecognized, invalid, or unsuitable"). Those files are
  # sealed into Vesper.app's CodeResources when signing the app bundle itself.
  # SwiftPM's swiftbuild backend emits standard Info.plist bundles, which we
  # sign inside-out here.
  if [[ ! -f "${bundle}/Contents/Info.plist" && ! -f "${bundle}/Info.plist" ]]; then
    return 0
  fi
  run_codesign "${sign_flags[@]}" "$@"
}

if [[ "${identity}" == "-" ]]; then
  log "signing ad hoc (set VESPER_CODESIGN_IDENTITY for a stable identity)"
else
  log "signing with '${identity}' (hardened_runtime=${hardened_runtime}, timestamp=${codesign_timestamp})"
fi
if (( !client_only )); then
  count=0
  for sub in postgres; do
    while IFS= read -r f; do
      sign_macho "${f}" || { echo "codesign failed: ${f}" >&2; exit 1; }
      count=$((count + 1))
    done < <(find "${contents}/Resources/${sub}" -type f ! -type l -print0 | xargs -0 file --no-pad | grep ': Mach-O' | sed 's/: Mach-O.*$//')
  done
  log "signed ${count} Mach-O files"
  sign_macho --entitlements "${vz_entitlements}" "${contents}/Resources/bin/vesper"
  if [[ -x "${contents}/Resources/bin/vesper-vz" ]]; then
    sign_macho --entitlements "${vz_entitlements}" "${contents}/Resources/bin/vesper-vz"
  fi
  for helper in vesper-matte vesper-pdf vesper-codegraph vesper-contained-exec; do
    if [[ -x "${contents}/Resources/bin/${helper}" ]]; then
      sign_macho "${contents}/Resources/bin/${helper}"
    fi
  done
fi
for helper in VesperHost VesperReader VesperConfirm VesperRecorder VesperDictation; do
  case "$helper" in
    VesperHost|VesperRecorder|VesperDictation) sign_macho --entitlements "$effective_app_entitlements" "$contents/MacOS/$helper" ;;
    *) sign_macho "$contents/MacOS/$helper" ;;
  esac
done
sign_bundle "${contents}/Resources/Vesper_VesperCore.bundle"
sign_bundle "${contents}/Resources/Vesper_SwiftMath.bundle"
if [[ "${hardened_runtime}" == "1" || -n "${provisioning_profile}" ]]; then
  sign_macho --entitlements "${effective_app_entitlements}" "${app}"
else
  sign_macho "${app}"
fi
codesign --verify --strict "${app}"

log "built ${app}"
