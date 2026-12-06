# Mac app: how Vesper.app updates (LAZYAGENTS-249)

Status: **Developer ID signed, notarized, and self-updating** for release builds (with automatic fallback to opening the GitHub release page on local ad-hoc dev builds). Releases are published from version tags via `.github/workflows/mac-release.yml` or `scripts/mac-release-local.sh`.

## How updates work

Release builds are signed with Developer ID + Hardened Runtime and notarized with Apple (`MACOS_CERT_P12_BASE64`, `VESPER_CODESIGN_IDENTITY`, `APPLE_API_KEY_*`). Because the app ships with zero external binary dependencies (all Swift packages are vendored offline), Vesper implements a native, cryptographically verified in-place DMG installer (`macos/Sources/Vesper/System/UpdateInstaller.swift`):

1. **Release feed check (`Updates.swift` / `UpdateCheck.swift`)**: Settings › Updates › **Check for new versions daily** (or **Vesper › Check for Updates…**) fetches GitHub's latest published release, ignoring drafts and pre-releases, validates semver, and accepts only HTTPS URLs on trusted GitHub or feed hosts for the release page, `Vesper-arm64.dmg`, and `Vesper-arm64.dmg.sha256`.
2. **Cryptographic verification (`UpdateInstaller.downloadAndStage`)**:
   - Downloads `Vesper-arm64.dmg.sha256` and `Vesper-arm64.dmg` into a fresh temporary directory using an ephemeral, cookie-free `URLSession`, and verifies the DMG's streaming SHA-256 digest before touching disk images.
   - Mounts the DMG read-only (`hdiutil attach -nobrowse -readonly -plist`).
   - Verifies `Vesper.app` inside the DMG with `codesign --verify --deep --strict`, confirms its `TeamIdentifier` matches the running app's `TeamIdentifier` (refusing ad-hoc or cross-team builds), and checks Gatekeeper notarization with `spctl --assess --type execute`.
   - Copies the verified bundle with `ditto` and detaches the DMG.
3. **Atomic swap & relaunch (`UpdateInstaller.installAndRelaunch`)**:
   - Launches a detached swap script and triggers `NSApp.terminate(nil)` so `QuitCoordinator` confirms active runs and cleanly stops the embedded Postgres + API + runner stack.
   - If the user cancels quit, the script times out without modifying `Vesper.app`.
   - Once Vesper exits, the script backs up the old bundle, `ditto`-installs the verified bundle (restoring the backup on any failure), cleans up staging files, and relaunches `Vesper.app`.
4. **Ad-hoc dev fallback**: Unbundled or ad-hoc signed builds (`TeamIdentifier=not set`) skip in-place replacement and offer **Open Release Page** instead.
5. **Data survives upgrades & downgrade guard**: The data directory (`~/Library/Application Support/vesper-desktop`) lives outside the bundle; `vesper app` applies new migrations on next launch, and `app-state.json` guards against accidental downgrades.

## Publishing a release

`.github/workflows/mac-release.yml` publishes from a version tag:

```sh
git tag v0.2.0 && git push origin v0.2.0
```

- The tag sets the app version (`VERSION` stays as it is in git; the workflow
  stamps the tag's version into `VERSION` before `make -C macos dmg`, and
  `macos/scripts/build-app.sh` puts it in `Info.plist`). A suffix, like
  `v0.7.5-rc.1`, publishes a pre-release, which installed apps don't announce:
  use it to try a build first.
- The release carries `Vesper-arm64.dmg` (+ `.sha256`) and
  `agent-base.erofs` (+ `.sha256`). A packaged app downloads the agent
  image from its own version's release on first launch, checked against
  the checksum bundled in the DMG, so a fresh Mac needs nothing else.
  After an upgrade the bundled checksum changes, so the new image is
  downloaded once.
- To rebuild a published version (a broken build, a re-run), run the
  workflow by hand with the tag: it replaces the release's files.
- The kernel is cached by its inputs; the agent image is rebuilt every
  release. The build fails if the image passes GitHub's 2 GiB asset limit.

### Building and uploading a release locally

When GitHub's `macos-26` runner pool is slow or stuck queued, build the DMG on
an Apple Silicon Mac and publish the same release assets with
`scripts/mac-release-local.sh`:

```sh
git checkout v0.3.0

# Reuse kernel + rootfs already built by CI's `images` job (no Docker needed):
scripts/mac-release-local.sh v0.3.0 --from-run
# or pin a specific workflow run ID:
scripts/mac-release-local.sh v0.3.0 --from-run 45224199657

# Or build kernel + rootfs locally too:
scripts/mac-release-local.sh v0.3.0 --build-images

# Or re-upload only the DMG to an existing release:
scripts/mac-release-local.sh v0.3.0 --dmg-only
```

- Temporarily stamps the tag's version into `VERSION` for `make -C macos dmg`
  and restores `VERSION` on exit.
- Creates the release (with `--prerelease` for suffixed tags like `v0.3.0-rc.1`)
  if it doesn't exist yet, or updates it with `--clobber` if it does.
- Pass `--no-upload` to test the build without touching GitHub, or
  `VESPER_CODESIGN_IDENTITY=...` to sign with a stable local identity.

## Notes

- In-place updates require the app to live in a user-writable location (such as `/Applications`) and be signed with the same Developer ID Team ID as the downloaded release.
