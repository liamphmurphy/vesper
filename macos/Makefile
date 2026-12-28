# The native macOS app. See ../docs/dev/native-mac-app.md.
# To rebuild images (if needed), build Vesper.app, and install to /Applications,
# run `make mac-app` from the repository root.
APP := build/Vesper.app
CLIENT_DMG := build/Vesper-arm64-client.dmg
LOCAL_DMG := build/Vesper-arm64.dmg

.PHONY: rust-ffi build test check swift-build swift-test gpui-build gpui-test gpui-check dmg dmg-local dmg-all clean

# The Rust client core VesperCore links (Package.swift). Skips in a second when nothing changed.
rust-ffi:
	../scripts/build-rust-apple.sh --macos-only

build: swift-build gpui-build

test: swift-test gpui-test

check: build test

# Swift alone: the agent `mac` sandbox has no Rust toolchain, so its PR gate runs these.
swift-build: rust-ffi
	swift build

swift-test: rust-ffi
	swift test

# GPUI (rust/vesper-gpui) needs a Rust toolchain but not macOS: it also builds and tests on Linux
# with pkg-config and the fontconfig, freetype, xkbcommon, Wayland and X11 dev packages.
gpui-build:
	cd ../rust/vesper-gpui && cargo build --locked

gpui-test:
	cd ../rust/vesper-gpui && cargo test --locked --features snapshots
	cd ../rust/vesper-gpui && python3 scripts/check-parity.py

gpui-check: gpui-build gpui-test

# Packs build/Vesper.app into a DMG (+ .sha256), signing and notarizing when credentials are set.
define pack_dmg
	rm -rf build/dmg-root $(1)
	mkdir -p build/dmg-root
	ditto $(APP) build/dmg-root/Vesper.app
	ln -s /Applications build/dmg-root/Applications
	hdiutil create -volname Vesper -srcfolder build/dmg-root -fs HFS+ -format UDZO -ov $(1)
	rm -rf build/dmg-root
	@if [ "$${VESPER_NOTARIZE:-}" = "1" ] || { [ -n "$${VESPER_CODESIGN_IDENTITY:-}" ] && [ "$${VESPER_CODESIGN_IDENTITY}" != "-" ] && [ -n "$${VESPER_NOTARY_PROFILE:-}$${APPLE_API_KEY_ID:-}$${APPLE_ID:-}" ]; }; then \
		./scripts/notarize-dmg.sh $(1); \
	elif [ -n "$${VESPER_CODESIGN_IDENTITY:-}" ] && [ "$${VESPER_CODESIGN_IDENTITY}" != "-" ]; then \
		codesign --force --sign "$${VESPER_CODESIGN_IDENTITY}" $(1); \
	fi
	cd build && shasum -a 256 $(notdir $(1)) > $(notdir $(1)).sha256
	@echo "Built $(1)"
endef

# Viewer-only DMG (remote control plane; no PostgreSQL, Nix, or microVM images required).
dmg:
	./scripts/build-app.sh --client-only
	$(call pack_dmg,$(CLIENT_DMG))

# Full local stack DMG (bundles vesper server, PostgreSQL 17, fonts, sidecars, and vmlinux).
# SKIP_STAGE=1 reuses macos/staged as-is; VESPER_CODESIGN_IDENTITY picks the signing identity.
dmg-local:
	./scripts/build-app.sh
	$(call pack_dmg,$(LOCAL_DMG))

# Builds both viewer and full local stack DMGs while compiling vesper-gpui and VesperHost once.
# Used by .github/workflows/mac-release.yml and scripts/mac-release-local.sh.
dmg-all: dmg
	./scripts/build-app.sh --from-build
	$(call pack_dmg,$(LOCAL_DMG))

clean:
	rm -rf build .build
