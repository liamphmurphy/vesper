# The native macOS app. See ../docs/dev/native-mac-app.md.
# To rebuild images (if needed), build Vesper.app, and install to /Applications,
# run `make mac-app` from the repository root.
APP := build/Vesper.app
DMG := build/Vesper-arm64.dmg

.PHONY: rust-ffi build test check dmg clean

# The Rust client core VesperCore links (Package.swift). Skips in a second when nothing changed.
rust-ffi:
	../scripts/build-rust-apple.sh --macos-only

build: rust-ffi
	swift build
	cd ../rust/vesper-gpui && cargo +stable build --locked

test: rust-ffi
	swift test
	cd ../rust/vesper-gpui && cargo +stable test --locked --features snapshots
	cd ../rust/vesper-gpui && python3 scripts/check-parity.py

check: build test

# Builds build/Vesper.app and packs build/Vesper-arm64.dmg (+ .sha256) for releases.
# Used by .github/workflows/mac-release.yml and scripts/mac-release-local.sh.
# SKIP_STAGE=1 reuses macos/staged as-is; VESPER_CODESIGN_IDENTITY picks the signing identity.
# When VESPER_NOTARIZE=1 (or notary credentials are set with a Developer ID identity), the DMG is
# signed, notarized, and stapled before computing its .sha256.
dmg:
	./scripts/build-app.sh
	rm -rf build/dmg-root $(DMG)
	mkdir -p build/dmg-root
	ditto $(APP) build/dmg-root/Vesper.app
	ln -s /Applications build/dmg-root/Applications
	hdiutil create -volname Vesper -srcfolder build/dmg-root -fs HFS+ -format UDZO -ov $(DMG)
	rm -rf build/dmg-root
	@if [ "$${VESPER_NOTARIZE:-}" = "1" ] || { [ -n "$${VESPER_CODESIGN_IDENTITY:-}" ] && [ "$${VESPER_CODESIGN_IDENTITY}" != "-" ] && [ -n "$${VESPER_NOTARY_PROFILE:-}$${APPLE_API_KEY_ID:-}$${APPLE_ID:-}" ]; }; then \
		./scripts/notarize-dmg.sh $(DMG); \
	elif [ -n "$${VESPER_CODESIGN_IDENTITY:-}" ] && [ "$${VESPER_CODESIGN_IDENTITY}" != "-" ]; then \
		codesign --force --sign "$${VESPER_CODESIGN_IDENTITY}" $(DMG); \
	fi
	cd build && shasum -a 256 Vesper-arm64.dmg > Vesper-arm64.dmg.sha256
	@echo "Built $(DMG)"

clean:
	rm -rf build .build
