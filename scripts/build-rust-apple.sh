#!/usr/bin/env bash
# Builds rust/vesper-client for Apple platforms and stages what macos/Package.swift links:
#
#   macos/staged/rust-ffi/VesperClientFFI.xcframework   static libraries for macOS arm64, iOS arm64
#                                                       and the iOS arm64 Simulator, plus the C header
#   macos/staged/rust-ffi/Swift/vesper_client.swift     the UniFFI Swift bindings (VesperClient target)
#   macos/staged/rust-ffi/API/API+{Schemas,Operations}.swift  OpenAPI Swift bindings (VesperAPI target)
#
# Both are generated and git-ignored. A stamp of the inputs (the crate's sources, the workspace
# manifest and lockfile, this script) skips the build when nothing changed, so an unchanged tree
# costs a hash and no cargo at all: that is what lets a machine without Rust (the agents' macOS
# VM) build the app from output staged elsewhere (scripts/mac-rust-ffi.sh).
#
# Runs on macOS and on Linux: the static libraries need no Apple linker, and the xcframework is
# assembled by hand rather than with xcodebuild. With rustup it adds the three targets itself;
# on Linux without rustup it borrows one from nixpkgs.
#
# --macos-only builds just the macOS slice, unless iOS slices are already staged: then it
# rebuilds all three so a Mac build never leaves the iOS app without its libraries.
#
# Usage: scripts/build-rust-apple.sh [--macos-only] [--force | --print-stamp]
set -euo pipefail

repo_root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
out_dir="${repo_root}/macos/staged/rust-ffi"
xcframework="${out_dir}/VesperClientFFI.xcframework"
stamp_file="${out_dir}/.stamp"
force=0
print_stamp=0
macos_only=0
for arg in "$@"; do
  case "${arg}" in
    --force) force=1 ;;
    --print-stamp) print_stamp=1 ;;
    --macos-only) macos_only=1 ;;
    *)
      echo "usage: scripts/build-rust-apple.sh [--macos-only] [--force | --print-stamp]" >&2
      exit 2
      ;;
  esac
done

# --macos-only skips the iOS slices for Mac-only builds (make mac-app, make -C macos), but a
# rebuild replaces the whole staged directory. So when iOS slices are already staged (someone
# builds the iOS app on this machine), rebuild them too: dropping them would break the next
# Xcode iOS build, and keeping the old ones would leave them out of step with the new bindings.
if [[ "${macos_only}" == 1 ]] \
  && { [[ -f "${xcframework}/ios-arm64/libvesper_client.a" ]] || [[ -f "${xcframework}/ios-arm64-simulator/libvesper_client.a" ]]; }; then
  macos_only=0
fi

if [[ "${macos_only}" == 1 ]]; then
  targets=(aarch64-apple-darwin)
  slices=(
    "macos-arm64 aarch64-apple-darwin macos -"
  )
else
  targets=(aarch64-apple-darwin aarch64-apple-ios aarch64-apple-ios-sim)
  slices=(
    "macos-arm64 aarch64-apple-darwin macos -"
    "ios-arm64 aarch64-apple-ios ios -"
    "ios-arm64-simulator aarch64-apple-ios-sim ios simulator"
  )
fi

log() { printf '==> %s\n' "$*" >&2; }

sha256() {
  if command -v sha256sum >/dev/null 2>&1; then sha256sum "$@"; else shasum -a 256 "$@"; fi
}

# Hash of every input, independent of machine: paths are repo-relative and sorted bytewise.
input_stamp() {
  (
    cd "${repo_root}"
    {
      find rust/vesper-client rust/crates/client rust/crates/vesper-design rust/crates/vesper-proto protocol -path '*/target' -prune -o -type f \( -name '*.rs' -o -name '*.toml' -o -name '*.txt' -o -name '*.yaml' -o -name '*.json' -o -name '*.md' \) -print
      printf '%s\n' rust-toolchain.toml rust/Cargo.toml rust/Cargo.lock api/openapi.yaml rust/vesper-client/domain-api-schemas.yaml macos/Sources/VesperCore/Resources/designs/inter-metrics.json rust/crates/vesper-knowledge/assets/tokens.generated.json scripts/build-rust-apple.sh
    } | LC_ALL=C sort -u | while IFS= read -r f; do sha256 "$f"; done | sha256 | cut -c1-64
  )
}

if [[ "${print_stamp}" == 1 ]]; then
  printf '%s\n' "$(input_stamp)"
  exit 0
fi

stamp="$(input_stamp)"
slices_present=1
for slice in "${slices[@]}"; do
  read -r id _ _ _ <<<"${slice}"
  if [[ ! -f "${xcframework}/${id}/libvesper_client.a" ]]; then
    slices_present=0
    break
  fi
done
if [[ "${force}" == 0 && "${slices_present}" == 1 && -f "${stamp_file}" && "$(cat "${stamp_file}")" == "${stamp}" \
  && -d "${xcframework}" && -n "$(find "${out_dir}/Swift" -maxdepth 1 -name '*.swift' -print -quit 2>/dev/null)" \
  && -f "${out_dir}/API/API+Schemas.swift" && -f "${out_dir}/API/API+Operations.swift" && -f "${out_dir}/API/Domain+Schemas.swift" ]]; then
  log "VesperClientFFI is up to date"
  exit 0
fi

if ! command -v rustup >/dev/null 2>&1 && [[ "$(uname -s)" == "Linux" ]] && command -v nix >/dev/null 2>&1 \
  && [[ -z "${VESPER_RUST_APPLE_IN_NIX:-}" ]]; then
  log "No rustup on PATH; borrowing one from nixpkgs for the Apple std targets"
  export VESPER_RUST_APPLE_IN_NIX=1
  exec nix shell nixpkgs#rustup --command "${BASH_SOURCE[0]}" "$@"
fi

if command -v rustup >/dev/null 2>&1; then
  toolchain="stable"
  if [[ -f "${repo_root}/rust-toolchain.toml" ]]; then
    pinned="$(sed -n 's/^channel = "\(.*\)"/\1/p' "${repo_root}/rust-toolchain.toml" | head -n1)"
    [[ -n "${pinned}" ]] && toolchain="${pinned}"
  fi
  if ! rustup toolchain list | grep -Eq "^${toolchain}(-|[[:space:]]|$)"; then
    log "Installing Rust toolchain ${toolchain}"
    rustup toolchain install "${toolchain}" --profile minimal >&2
  fi
  rustup target add --toolchain "${toolchain}" "${targets[@]}" >&2
  toolchain_bin="$(dirname "$(rustup which --toolchain "${toolchain}" rustc)")"
  export PATH="${toolchain_bin}:${PATH}"
  if [[ -n "${RUSTC:-}" && "${RUSTC}" != "${toolchain_bin}/rustc" ]]; then
    unset RUSTC
  fi
  if [[ -n "${CARGO:-}" && "${CARGO}" != "${toolchain_bin}/cargo" ]]; then
    unset CARGO
  fi
fi

if ! command -v cargo >/dev/null 2>&1; then
  echo "error: cargo not found, and VesperClientFFI is missing or stale (${out_dir})." >&2
  echo "Install Rust with rustup (https://rustup.rs). In an agent run, stage it from Linux with scripts/mac-rust-ffi.sh." >&2
  exit 1
fi
sysroot="$(rustc --print sysroot)"
for target in "${targets[@]}"; do
  if [[ ! -d "${sysroot}/lib/rustlib/${target}" ]]; then
    echo "error: the Rust standard library for ${target} isn't installed; run: rustup target add ${targets[*]}" >&2
    exit 1
  fi
done

manifest="${repo_root}/rust/Cargo.toml"
target_dir="${repo_root}/rust/target"
export MACOSX_DEPLOYMENT_TARGET=26.0 IPHONEOS_DEPLOYMENT_TARGET=26.0
# Cap Cargo parallelism by default on Linux (matching root Makefile's lint-rust/test-rust)
# so split vesper-client release LLVM codegen (~1.76 GiB peak single-rustc, ~2.45 GiB at 2 jobs)
# stays comfortably within 8 GiB RAM on multi-vCPU no-swap microVMs while keeping macOS hosts
# and CI runners parallel.
if [[ "$(uname -s)" == "Linux" ]]; then
  export CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-2}"
fi

for target in "${targets[@]}"; do
  log "cargo: vesper-client staticlib for ${target}"
  cargo rustc --manifest-path "${manifest}" -p vesper-client --lib --release \
    --target "${target}" --crate-type staticlib
done

# The bindings come from the UniFFI metadata in the (unstripped) macOS archive; they're the same
# for every target.
log "cargo: uniffi-bindgen"
cargo build --manifest-path "${manifest}" -p vesper-client --features bindgen --bin uniffi-bindgen --release

work="$(mktemp -d)"
trap 'rm -rf "${work}"' EXIT
(cd "${repo_root}/rust" && "${target_dir}/release/uniffi-bindgen" generate \
  --config "${repo_root}/rust/vesper-client/uniffi.toml" \
  --library "${target_dir}/aarch64-apple-darwin/release/libvesper_client.a" \
  --language swift --no-format --out-dir "${work}/bindings" >&2)
mkdir -p "${work}/API"
(cd "${repo_root}/rust" && "${target_dir}/release/uniffi-bindgen" swift-api \
  --spec "${repo_root}/api/openapi.yaml" \
  --domain-schemas "${repo_root}/rust/vesper-client/domain-api-schemas.yaml" \
  --out-dir "${work}/API" >&2)

# Assemble the xcframework from the requested slices.
fw="${work}/VesperClientFFI.xcframework"
plist_entries=""
for slice in "${slices[@]}"; do
  read -r id target platform variant <<<"${slice}"
  mkdir -p "${fw}/${id}/Headers"
  cp "${target_dir}/${target}/release/libvesper_client.a" "${fw}/${id}/libvesper_client.a"
  cp "${work}/bindings/"*FFI.h "${fw}/${id}/Headers/"
  {
    printf 'module vesper_clientFFI {\n'
    while IFS= read -r hdr; do
      printf '    header "%s"\n' "$(basename "${hdr}")"
    done < <(find "${work}/bindings" -maxdepth 1 -name '*FFI.h' | LC_ALL=C sort)
    printf '    export *\n'
    printf '    use "Darwin"\n'
    printf '    use "_Builtin_stdbool"\n'
    printf '    use "_Builtin_stdint"\n'
    printf '}\n'
  } >"${fw}/${id}/Headers/module.modulemap"
  variant_entry=""
  [[ "${variant}" != "-" ]] && variant_entry="
			<key>SupportedPlatformVariant</key>
			<string>${variant}</string>"
  plist_entries+="
		<dict>
			<key>BinaryPath</key>
			<string>libvesper_client.a</string>
			<key>HeadersPath</key>
			<string>Headers</string>
			<key>LibraryIdentifier</key>
			<string>${id}</string>
			<key>LibraryPath</key>
			<string>libvesper_client.a</string>
			<key>SupportedArchitectures</key>
			<array>
				<string>arm64</string>
			</array>
			<key>SupportedPlatform</key>
			<string>${platform}</string>${variant_entry}
		</dict>"
done
cat >"${fw}/Info.plist" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
	<key>AvailableLibraries</key>
	<array>${plist_entries}
	</array>
	<key>CFBundlePackageType</key>
	<string>XFWK</string>
	<key>XCFrameworkFormatVersion</key>
	<string>1.0</string>
</dict>
</plist>
EOF

mkdir -p "${work}/Swift"
cp "${work}/bindings/"*.swift "${work}/Swift/"

rm -rf "${out_dir}"
mkdir -p "${out_dir}"
mv "${fw}" "${xcframework}"
mv "${work}/Swift" "${out_dir}/Swift"
mv "${work}/API" "${out_dir}/API"
printf '%s\n' "${stamp}" >"${stamp_file}"
log "Staged ${xcframework#"${repo_root}/"} and its Swift bindings"
