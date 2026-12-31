#!/bin/bash
# Regression test for macos/scripts/build-app.sh under macOS /bin/bash (Bash 3.2).
# Reproduces the macos-26 release CI environment where /usr/bin/env bash resolves
# to /bin/bash 3.2 and ad-hoc signing leaves optional codesign flag arrays empty.
set -euo pipefail

if [[ "$(uname -s)" != "Darwin" ]]; then
  echo "Skipping macOS build-app.sh test on $(uname -s)"
  exit 0
fi

repo_root="$(cd "$(dirname "$0")/../.." && pwd)"

# Ensure the system Bash 3.2 parser accepts all macOS release scripts.
/bin/bash -n \
  "${repo_root}/macos/scripts/build-app.sh" \
  "${repo_root}/macos/scripts/notarize-dmg.sh" \
  "${repo_root}/scripts/mac-release-local.sh"

/bin/bash "${repo_root}/scripts/mac-release-local.sh" --help >/dev/null

work="$(mktemp -d)"
trap 'rm -rf "${work}"' EXIT

# Build a tiny real arm64/host Mach-O executable so codesign and file(1) behave
# identically to real release binaries.
stub_bin="${work}/stub-macho"
cc -x c - -o "${stub_bin}" <<'EOF'
int main(void) { return 0; }
EOF

# Mirror the minimal repo layout expected by macos/scripts/build-app.sh.
fixture="${work}/repo"
mkdir -p \
  "${fixture}/deploy/microvm" \
  "${fixture}/macos/scripts" \
  "${fixture}/macos/Resources" \
  "${fixture}/macos/staged/bin" \
  "${fixture}/macos/staged/postgres/bin" \
  "${fixture}/macos/staged/fonts" \
  "${fixture}/macos/staged/images" \
  "${fixture}/rust/vesper-gpui/target/release" \
  "${fixture}/rust/vesper-gpui/scripts"

cp "${repo_root}/VERSION" "${fixture}/VERSION"
cp "${repo_root}/deploy/microvm/vz.entitlements" "${fixture}/deploy/microvm/vz.entitlements"
cp -R "${repo_root}/macos/Resources/." "${fixture}/macos/Resources/"
cp "${repo_root}/macos/scripts/build-app.sh" "${fixture}/macos/scripts/build-app.sh"
chmod 0755 "${fixture}/macos/scripts/build-app.sh"

cp "${stub_bin}" "${fixture}/rust/vesper-gpui/target/release/vesper-gpui"
chmod 0755 "${fixture}/rust/vesper-gpui/target/release/vesper-gpui"

# Stub SwiftPM build output directory (VesperHost + macOS resource bundles).
swift_bin_dir="${work}/swift-release"
mkdir -p "${swift_bin_dir}"
cp "${stub_bin}" "${swift_bin_dir}/VesperHost"
chmod 0755 "${swift_bin_dir}/VesperHost"

populate_resource_bundles() {
  local layout="$1"
  rm -rf \
    "${swift_bin_dir}/Vesper_VesperCore.bundle" \
    "${swift_bin_dir}/Vesper_SwiftMath.bundle"

  if [[ "${layout}" == "flat" ]]; then
    # SwiftPM native (llbuild) backend (Xcode 26 / macos-26 CI): flat resource
    # directories without Contents/Info.plist.
    mkdir -p \
      "${swift_bin_dir}/Vesper_VesperCore.bundle/designs" \
      "${swift_bin_dir}/Vesper_SwiftMath.bundle/mathFonts.bundle"
    printf '{}\n' > "${swift_bin_dir}/Vesper_VesperCore.bundle/designs/inter-metrics.json"
    printf 'font\n' > "${swift_bin_dir}/Vesper_SwiftMath.bundle/mathFonts.bundle/latinmodern-math.otf"
    return
  fi

  # SwiftPM swiftbuild backend (Xcode 27+): structured macOS bundles with Contents/Info.plist.
  for bundle_name in Vesper_VesperCore Vesper_SwiftMath; do
    bundle_dir="${swift_bin_dir}/${bundle_name}.bundle"
    mkdir -p "${bundle_dir}/Contents/Resources"
    cat > "${bundle_dir}/Contents/Info.plist" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleIdentifier</key>
  <string>com.vesper.test.${bundle_name}</string>
  <key>CFBundleName</key>
  <string>${bundle_name}</string>
  <key>CFBundlePackageType</key>
  <string>BNDL</string>
  <key>CFBundleVersion</key>
  <string>1</string>
</dict>
</plist>
EOF
  done
  mkdir -p \
    "${swift_bin_dir}/Vesper_VesperCore.bundle/Contents/Resources/designs" \
    "${swift_bin_dir}/Vesper_SwiftMath.bundle/Contents/Resources/mathFonts.bundle"
  printf '{}\n' > "${swift_bin_dir}/Vesper_VesperCore.bundle/Contents/Resources/designs/inter-metrics.json"
  printf 'font\n' > "${swift_bin_dir}/Vesper_SwiftMath.bundle/Contents/Resources/mathFonts.bundle/latinmodern-math.otf"
}

# Stub compile-helpers.sh to install real Mach-O helper binaries quickly.
cat > "${fixture}/rust/vesper-gpui/scripts/compile-helpers.sh" <<EOF
#!/bin/bash
set -euo pipefail
bundle="\$1"
for helper in VesperReader VesperConfirm VesperRecorder VesperDictation; do
  cp "${stub_bin}" "\${bundle}/Contents/MacOS/\${helper}"
  chmod 0755 "\${bundle}/Contents/MacOS/\${helper}"
done
EOF
chmod 0755 "${fixture}/rust/vesper-gpui/scripts/compile-helpers.sh"

# Populate staged local-stack resources (bin, postgres, fonts, images).
for helper in vesper vesper-vz vesper-codegraph vesper-contained-exec; do
  cp "${stub_bin}" "${fixture}/macos/staged/bin/${helper}"
  chmod 0755 "${fixture}/macos/staged/bin/${helper}"
done
cp "${stub_bin}" "${fixture}/macos/staged/postgres/bin/postgres"
chmod 0755 "${fixture}/macos/staged/postgres/bin/postgres"
printf 'font\n' > "${fixture}/macos/staged/fonts/Inter.ttf"
printf 'kernel\n' > "${fixture}/macos/staged/images/vmlinux"

# Put /bin/bash first via a shim directory alongside a stub swift CLI so
# `#!/usr/bin/env bash` inside build-app.sh executes macOS Bash 3.2 even on
# developer machines that have Homebrew/Nix bash 5 earlier on PATH.
tool_bin="${work}/tool-bin"
mkdir -p "${tool_bin}"
ln -s /bin/bash "${tool_bin}/bash"
cat > "${tool_bin}/swift" <<EOF
#!/bin/bash
set -euo pipefail
if [[ "\$*" == *"--show-bin-path"* ]]; then
  printf '%s\n' "${swift_bin_dir}"
  exit 0
fi
echo "unexpected swift invocation: \$*" >&2
exit 99
EOF
chmod 0755 "${tool_bin}/swift"

test_path="${tool_bin}:/usr/bin:/bin:/usr/sbin:/sbin"
app="${fixture}/macos/build/Vesper.app"

run_build() {
  local label="$1"
  shift
  local out rc=0
  out="$("$@" 2>&1)" || rc=$?
  if [[ "${rc}" -ne 0 ]]; then
    echo "${label} failed (exit ${rc}):" >&2
    printf '%s\n' "${out}" >&2
    exit 1
  fi
  if grep -q "unbound variable" <<<"${out}"; then
    echo "${label} hit unbound variable:" >&2
    printf '%s\n' "${out}" >&2
    exit 1
  fi
}

# 1. Viewer-only (--client-only --from-build) ad-hoc signing with flat SwiftPM
#    native resource bundles (no Contents/Info.plist, matching macos-26 CI).
populate_resource_bundles "flat"
run_build "client-only build (flat SwiftPM bundles)" \
  env -i PATH="${test_path}" HOME="${HOME}" TMPDIR="${work}" \
  "${fixture}/macos/scripts/build-app.sh" --client-only --from-build
codesign --verify --strict --verbose=2 "${app}"
codesign --verify --deep --strict "${app}"
for executable in Vesper VesperHost VesperConfirm VesperReader VesperRecorder VesperDictation; do
  codesign --verify --strict "${app}/Contents/MacOS/${executable}"
done
grep -q "Resources/Vesper_VesperCore.bundle/designs/inter-metrics.json" \
  "${app}/Contents/_CodeSignature/CodeResources"
grep -q "Resources/Vesper_SwiftMath.bundle/mathFonts.bundle/latinmodern-math.otf" \
  "${app}/Contents/_CodeSignature/CodeResources"
if [[ -e "${app}/Contents/Resources/bin" || -e "${app}/Contents/Resources/postgres" ]]; then
  echo "client-only Vesper.app unexpectedly contains local stack resources" >&2
  exit 1
fi

# 2. Full local stack (--from-build, SKIP_STAGE=1) ad-hoc signing with flat
#    SwiftPM native resource bundles under Bash 3.2.
run_build "local-stack build (flat SwiftPM bundles)" \
  env -i PATH="${test_path}" HOME="${HOME}" TMPDIR="${work}" SKIP_STAGE=1 \
  "${fixture}/macos/scripts/build-app.sh" --from-build
codesign --verify --strict --verbose=2 "${app}"
codesign --verify --deep --strict "${app}"
codesign --verify --strict "${app}/Contents/Resources/bin/vesper"
codesign --verify --strict "${app}/Contents/Resources/bin/vesper-vz"
codesign --verify --strict "${app}/Contents/Resources/postgres/bin/postgres"
for executable in Vesper VesperHost VesperConfirm VesperReader VesperRecorder VesperDictation; do
  codesign --verify --strict "${app}/Contents/MacOS/${executable}"
done
codesign -d --entitlements :- "${app}/Contents/Resources/bin/vesper" 2>&1 \
  | grep -q "com.apple.security.virtualization"
codesign -d --entitlements :- "${app}/Contents/Resources/bin/vesper-vz" 2>&1 \
  | grep -q "com.apple.security.virtualization"

# 3. Structured SwiftPM swiftbuild resource bundles (Contents/Info.plist) are
#    signed inside-out and pass strict + deep verification.
populate_resource_bundles "plist"
run_build "client-only build (Info.plist SwiftPM bundles)" \
  env -i PATH="${test_path}" HOME="${HOME}" TMPDIR="${work}" \
  "${fixture}/macos/scripts/build-app.sh" --client-only --from-build
codesign --verify --strict "${app}/Contents/Resources/Vesper_VesperCore.bundle"
codesign --verify --strict "${app}/Contents/Resources/Vesper_SwiftMath.bundle"
codesign --verify --strict --verbose=2 "${app}"
codesign --verify --deep --strict "${app}"

# 4. Real codesign failures must fail build-app.sh instead of being swallowed.
populate_resource_bundles "flat"
set +e
bad_out="$(
  env -i PATH="${test_path}" HOME="${HOME}" TMPDIR="${work}" \
    VESPER_CODESIGN_IDENTITY="Vesper Nonexistent Test Identity" \
    "${fixture}/macos/scripts/build-app.sh" --client-only --from-build 2>&1
)"
bad_rc=$?
set -e
if [[ "${bad_rc}" -eq 0 ]]; then
  echo "expected build-app.sh to fail with an invalid signing identity, got exit 0:" >&2
  printf '%s\n' "${bad_out}" >&2
  exit 1
fi

echo "macOS build-app.sh Bash 3.2 signing regression tests passed"
