# Vesper for macOS (native shell)

Swift app that supervises the bundled `vesper app` and shows the web UI in native windows. Design,
contracts and the parity checklist: [`docs/dev/native-mac-app.md`](../docs/dev/native-mac-app.md).

```
make mac-app                        # auto-rebuild stale VM images, build/sign Vesper.app, install to /Applications
SKIP_STAGE=1 make mac-app           # reuse macos/staged as it is (fast)
make test-mac                       # swift test (VesperCore)
make -C macos dmg                   # pack build/Vesper-arm64.dmg (+ .sha256) for releases
VESPER_STACK_IT=1 swift test --filter StackIntegrationTests   # starts the real stack (needs macos/staged)
```

The app's data is `~/Library/Application Support/vesper-desktop` (one Postgres data dir, so run one
Vesper at a time). `VESPER_USER_DATA_DIR` points the app somewhere else.

`scripts/gen-icon.mjs` and `scripts/gen-tray-icons.mjs` regenerate `Resources/AppIcon.icns` and
`Resources/tray/` from `design-worker/assets/logo.svg` (they use `@resvg/resvg-js` from `design-worker/node_modules`).

## Signing with a stable identity

`make mac-app` signs ad hoc (`-`) by default. An ad hoc signature changes with every build, so macOS
forgets Keychain "Always Allow" choices and privacy grants (Screen Recording, Notifications,
Automation) each time you rebuild. A self-signed code-signing certificate gives every build the same
identity, so those grants stick.

Create one once, in Keychain Access:

1. Keychain Access, menu **Keychain Access > Certificate Assistant > Create a Certificate…**
2. Name: `Vesper Local Signing`. Identity Type: **Self Signed Root**. Certificate Type: **Code Signing**.
   Click **Create**.
3. Find it under **My Certificates** in the login keychain, double-click it, open **Trust**, and set
   **Code Signing** to **Always Trust** (you'll be asked for your password).
4. Check that it's usable: `security find-identity -v -p codesigning` lists `Vesper Local Signing`.

Then build with it:

```
VESPER_CODESIGN_IDENTITY="Vesper Local Signing" make mac-app
```

Put the variable in your shell profile to use it for every build. The first launch after switching
identity asks again for Keychain and privacy access; after that it doesn't. `bin/vesper` always gets
`deploy/microvm/vz.entitlements` (Virtualization.framework, plus unsigned executable memory for
run_script's WebAssembly sandbox), whichever identity signs it.

This is for local builds. It isn't a Developer ID signature and the app is not notarised, so
Gatekeeper still asks on a Mac that downloaded it.

## Developer ID signing, Hardened Runtime & notarization

With a paid Apple Developer Program account, set `VESPER_CODESIGN_IDENTITY` to your
`Developer ID Application` certificate:

```sh
export VESPER_CODESIGN_IDENTITY="Developer ID Application: Your Name (TEAMID)"
make mac-app
```

When `VESPER_CODESIGN_IDENTITY` starts with `Developer ID `, `macos/scripts/build-app.sh`
automatically enables Hardened Runtime (`--options runtime`), secure timestamps (`--timestamp`),
and per-binary entitlements (`macos/Resources/Vesper.entitlements`, `macos/Resources/Node.entitlements`,
and `deploy/microvm/vz.entitlements` for `bin/vesper`).

- **DMG notarization:** store a `notarytool` profile once (`xcrun notarytool store-credentials vesper-notary …`)
  and set `VESPER_NOTARY_PROFILE=vesper-notary`. `make -C macos dmg` and `scripts/mac-release-local.sh`
  will sign, notarize, and staple `Vesper-arm64.dmg` before writing its `.sha256`.
  In GitHub Actions (`.github/workflows/mac-release.yml`), set `MACOS_CERT_P12_BASE64`,
  `MACOS_CERT_PASSWORD`, `VESPER_CODESIGN_IDENTITY`, `APPLE_API_KEY_P8_BASE64`, `APPLE_API_KEY_ID`,
  and `APPLE_API_ISSUER_ID` (plus optional `MACOS_PROVISIONING_PROFILE_BASE64`).
- **Data Protection Keychain:** macOS requires an embedded provisioning profile to authorize
  `kSecUseDataProtectionKeychain`. Point `VESPER_PROVISIONING_PROFILE` at a Developer ID
  provisioning profile for `com.vesper.mac` (with Keychain Sharing enabled) and `build-app.sh`
  will embed it and merge its `application-identifier` and `keychain-access-groups` entitlements.
  Without a profile (or on ad-hoc builds), `SecretsKeyStore` and `KeychainBrowserCredentialStore`
  automatically fall back to the login Keychain.
