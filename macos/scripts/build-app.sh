#!/usr/bin/env bash
# Assembles and signs macos/build/Vesper.app (docs/dev/native-mac-app.md, "Processes and files").
#
#   make mac-app                 rebuild stale VM images, build Vesper.app, and install to /Applications
#   SKIP_STAGE=1 make mac-app    reuse macos/staged as it is
#
# Environment:
#   VESPER_CODESIGN_IDENTITY     a code-signing identity (see macos/README.md); default "-" (ad hoc)
#   VESPER_HARDENED_RUNTIME      1 to enable --options runtime (default: 1 for Developer ID, else 0)
#   VESPER_CODESIGN_TIMESTAMP    1 to pass --timestamp (default: 1 for Developer ID, else 0)
#   VESPER_PROVISIONING_PROFILE  optional .provisionprofile for Vesper.app (enables Data Protection Keychain)
#   SKIP_STAGE=1                 don't run scripts/stage-mac-resources.sh
#   NODE_VERSION                 Node release to bundle (default below); cached in ~/.cache/vesper/node
set -euo pipefail

script_dir="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
macos_dir="$(cd "${script_dir}/.." && pwd)"
repo_root="$(cd "${macos_dir}/.." && pwd)"
res_src="${macos_dir}/staged"
out_dir="${macos_dir}/build"
app="${out_dir}/Vesper.app"
contents="${app}/Contents"
identity="${VESPER_CODESIGN_IDENTITY:--}"
node_version="${NODE_VERSION:-v24.22.3}"
node_cache="${HOME}/.cache/vesper/node"
vz_entitlements="${repo_root}/deploy/microvm/vz.entitlements"
app_entitlements="${macos_dir}/Resources/Vesper.entitlements"
node_entitlements="${macos_dir}/Resources/Node.entitlements"
provisioning_profile="${VESPER_PROVISIONING_PROFILE:-}"

is_developer_id=0
if [[ "${identity}" == "Developer ID "* ]]; then
  is_developer_id=1
fi
hardened_runtime="${VESPER_HARDENED_RUNTIME:-${is_developer_id}}"
codesign_timestamp="${VESPER_CODESIGN_TIMESTAMP:-${is_developer_id}}"

tmp_paths=()
cleanup() {
  for p in "${tmp_paths[@]+"${tmp_paths[@]}"}"; do
    [[ -n "${p}" && -e "${p}" ]] && rm -rf "${p}"
  done
}
trap cleanup EXIT

log() { printf '==> %s\n' "$*"; }

[[ -f "${vz_entitlements}" ]] || { echo "Missing ${vz_entitlements}" >&2; exit 1; }
[[ -f "${app_entitlements}" ]] || { echo "Missing ${app_entitlements}" >&2; exit 1; }
[[ -f "${node_entitlements}" ]] || { echo "Missing ${node_entitlements}" >&2; exit 1; }
if [[ -n "${provisioning_profile}" ]]; then
  [[ -f "${provisioning_profile}" ]] || { echo "Missing provisioning profile: ${provisioning_profile}" >&2; exit 1; }
fi

# 1. Swift executable, after the Rust client core it links (skips when current).
"${repo_root}/scripts/build-rust-apple.sh"
log "swift build -c release"
(cd "${macos_dir}" && swift build -c release --product Vesper)
bin_dir="$(cd "${macos_dir}" && swift build -c release --show-bin-path)"
[[ -x "${bin_dir}/Vesper" ]] || { echo "Missing ${bin_dir}/Vesper" >&2; exit 1; }
# VesperCore's resources (Shiki for code blocks; CodeHighlighter.bundledScript finds them in Resources).
core_bundle="${bin_dir}/Vesper_VesperCore.bundle"
[[ -d "${core_bundle}" ]] || { echo "Missing ${core_bundle}" >&2; exit 1; }
# SwiftMath's font (Latin Modern Math) for chat math; its Bundle.module looks in Resources too.
math_bundle="${bin_dir}/Vesper_SwiftMath.bundle"
[[ -d "${math_bundle}" ]] || { echo "Missing ${math_bundle}" >&2; exit 1; }

# 2. Resources (bin/vesper, postgres, design-worker, images).
if [[ "${SKIP_STAGE:-}" != "1" ]]; then
  log "staging resources"
  bash "${repo_root}/scripts/stage-mac-resources.sh"
else
  log "SKIP_STAGE=1: reusing ${res_src}"
fi
for sub in bin postgres design-worker images; do
  [[ -d "${res_src}/${sub}" ]] || { echo "Missing ${res_src}/${sub} (run without SKIP_STAGE=1)" >&2; exit 1; }
done
[[ -x "${res_src}/bin/vesper" ]] || { echo "Missing ${res_src}/bin/vesper" >&2; exit 1; }

# 3. Node 24 (the official darwin-arm64 build).
mkdir -p "${node_cache}"
node_tgz="node-${node_version}-darwin-arm64.tar.gz"
node_bin="${node_cache}/${node_version}/node"
if [[ ! -x "${node_bin}" ]]; then
  log "downloading Node ${node_version}"
  dl="$(mktemp -d)"
  tmp_paths+=("${dl}")
  curl -fsSL "https://nodejs.org/dist/${node_version}/${node_tgz}" -o "${dl}/${node_tgz}"
  curl -fsSL "https://nodejs.org/dist/${node_version}/SHASUMS256.txt" -o "${dl}/SHASUMS256.txt"
  expected="$(awk -v f="${node_tgz}" '$2 == f { print $1 }' "${dl}/SHASUMS256.txt")"
  actual="$(shasum -a 256 "${dl}/${node_tgz}" | awk '{ print $1 }')"
  if [[ -z "${expected}" || "${expected}" != "${actual}" ]]; then
    echo "Node checksum mismatch for ${node_tgz} (expected '${expected}', got '${actual}')" >&2
    exit 1
  fi
  tar -xzf "${dl}/${node_tgz}" -C "${dl}" "node-${node_version}-darwin-arm64/bin/node"
  mkdir -p "${node_cache}/${node_version}"
  cp "${dl}/node-${node_version}-darwin-arm64/bin/node" "${node_bin}"
  chmod 0755 "${node_bin}"
fi

# 4. Assemble the bundle.
log "assembling ${app}"
rm -rf "${app}"
mkdir -p "${contents}/MacOS" "${contents}/Resources/node/bin" "${contents}/Resources/tray"
cp "${bin_dir}/Vesper" "${contents}/MacOS/Vesper"
chmod 0755 "${contents}/MacOS/Vesper"
ditto "${core_bundle}" "${contents}/Resources/Vesper_VesperCore.bundle"
ditto "${math_bundle}" "${contents}/Resources/Vesper_SwiftMath.bundle"
for sub in bin postgres design-worker images; do
  ditto "${res_src}/${sub}" "${contents}/Resources/${sub}"
done
cp "${node_bin}" "${contents}/Resources/node/bin/node"
chmod 0755 "${contents}/Resources/node/bin/node"
cp "${macos_dir}/Resources/AppIcon.icns" "${contents}/Resources/AppIcon.icns"
cp "${macos_dir}/Resources/tray/"*.png "${contents}/Resources/tray/"

version="$(tr -d '[:space:]' < "${repo_root}/VERSION")"
build="$(git -C "${repo_root}" rev-list --count HEAD 2>/dev/null || echo 1)"
sed -e "s/@VERSION@/${version}/g" -e "s/@BUILD@/${build}/g" "${macos_dir}/Resources/Info.plist" > "${contents}/Info.plist"
plutil -lint "${contents}/Info.plist" >/dev/null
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

# 6. Sign inside-out: every Mach-O under postgres, design-worker and node, then
#    node/bin/node with JIT entitlements (when hardened runtime is on), then
#    bin/vesper with the Virtualization entitlement, then helper binaries and
#    resource bundles, then Vesper.app (no --deep, so inner binaries keep their
#    own entitlements).
sign_flags=(--force --sign "${identity}")
if [[ "${codesign_timestamp}" == "1" ]]; then
  sign_flags+=(--timestamp)
else
  sign_flags+=(--timestamp=none)
fi
sign_macho() {
  local extra=()
  if [[ "${hardened_runtime}" == "1" ]]; then
    extra+=(--options runtime)
  fi
  codesign "${sign_flags[@]}" "${extra[@]}" "$@"
}
sign_bundle() {
  codesign "${sign_flags[@]}" "$@"
}

if [[ "${identity}" == "-" ]]; then
  log "signing ad hoc (set VESPER_CODESIGN_IDENTITY for a stable identity)"
else
  log "signing with '${identity}' (hardened_runtime=${hardened_runtime}, timestamp=${codesign_timestamp})"
fi
count=0
for sub in postgres design-worker node; do
  while IFS= read -r f; do
    sign_macho "${f}" >/dev/null 2>&1 || { echo "codesign failed: ${f}" >&2; sign_macho "${f}"; exit 1; }
    count=$((count + 1))
  done < <(find "${contents}/Resources/${sub}" -type f ! -type l -print0 | xargs -0 file --no-pad | grep ': Mach-O' | sed 's/: Mach-O.*$//')
done
log "signed ${count} Mach-O files"
if [[ "${hardened_runtime}" == "1" ]]; then
  sign_macho --entitlements "${node_entitlements}" "${contents}/Resources/node/bin/node" 2>&1 | grep -v 'replacing existing signature' || true
fi
sign_macho --entitlements "${vz_entitlements}" "${contents}/Resources/bin/vesper" 2>&1 | grep -v 'replacing existing signature' || true
if [[ -x "${contents}/Resources/bin/vesper-vz" ]]; then
  sign_macho --entitlements "${vz_entitlements}" "${contents}/Resources/bin/vesper-vz" 2>&1 | grep -v 'replacing existing signature' || true
fi
for helper in vesper-embed vesper-matte vesper-pdf vesper-sandbox vesper-codegraph; do
  if [[ -x "${contents}/Resources/bin/${helper}" ]]; then
    sign_macho "${contents}/Resources/bin/${helper}" 2>&1 | grep -v 'replacing existing signature' || true
  fi
done
sign_bundle "${contents}/Resources/Vesper_VesperCore.bundle" 2>&1 | grep -v 'replacing existing signature' || true
sign_bundle "${contents}/Resources/Vesper_SwiftMath.bundle" 2>&1 | grep -v 'replacing existing signature' || true
if [[ "${hardened_runtime}" == "1" || -n "${provisioning_profile}" ]]; then
  sign_macho --entitlements "${effective_app_entitlements}" "${app}" 2>&1 | grep -v 'replacing existing signature' || true
else
  sign_macho "${app}" 2>&1 | grep -v 'replacing existing signature' || true
fi

log "built ${app}"
