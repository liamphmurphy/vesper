import Foundation
import VesperClient

// Release feed & verified in-place update helpers. Signed Developer ID builds download the release
// DMG + SHA-256 checksum, verify the hash, signature, matching Team ID, and Gatekeeper notarization,
// then swap in place; local ad-hoc builds fall back to opening the GitHub release page. The data
// directory lives outside the bundle, so it survives every upgrade.

public struct ParsedVersion: Sendable, Equatable {
    public var major: Int
    public var minor: Int
    public var patch: Int
    public var pre: String
}

public struct UpdateInfo: Sendable, Equatable {
    public var version: String
    /// The release page to open; always https on github.com or the feed's own host.
    public var url: String
    public var name: String
    /// Direct HTTPS download URL for `Vesper-arm64.dmg` when present on a trusted host.
    public var dmgURL: String?
    /// Direct HTTPS download URL for `Vesper-arm64.dmg.sha256` when present on a trusted host.
    public var sha256URL: String?

    public init(version: String, url: String, name: String, dmgURL: String? = nil, sha256URL: String? = nil) {
        self.version = version
        self.url = url
        self.name = name
        self.dmgURL = dmgURL
        self.sha256URL = sha256URL
    }

    init(ffi: ShSetUpdateInfo) {
        self.version = ffi.version
        self.url = ffi.url
        self.name = ffi.name
        self.dmgURL = ffi.dmgUrl
        self.sha256URL = ffi.sha256Url
    }
}

public enum VersionTransition: Equatable, Sendable { case firstRun, same, upgrade, downgrade }

public enum Updates {
    public static func parseVersion(_ raw: String?) -> ParsedVersion? {
        shSetUpdatesParseVersion(raw: raw).map {
            ParsedVersion(major: Int($0.major), minor: Int($0.minor), patch: Int($0.patch), pre: $0.pre)
        }
    }

    /// Semver-style compare; a pre-release sorts before its release. Unparseable versions compare equal.
    public static func compareVersions(_ a: String, _ b: String) -> Int {
        Int(shSetUpdatesCompareVersions(a: a, b: b))
    }

    /// Reads a GitHub "latest release" response. Drafts and pre-releases are ignored; the page URL
    /// must be https on github.com or on the feed's host.
    public static func pickUpdate(currentVersion: String, feedURL: String, release: Any?) -> UpdateInfo? {
        guard let release, JSONSerialization.isValidJSONObject(release),
              let data = try? JSONSerialization.data(withJSONObject: release),
              let json = String(data: data, encoding: .utf8)
        else { return nil }
        return shSetUpdatesPick(currentVersion: currentVersion, feedUrl: feedURL, releaseJson: json)
            .map(UpdateInfo.init(ffi:))
    }

    public static let dmgAssetName = "Vesper-arm64.dmg"
    public static let dmgSHA256AssetName = "Vesper-arm64.dmg.sha256"

    /// True when `raw` is an HTTPS URL on GitHub's release asset hosts or the feed's own host.
    public static func isTrustedAssetURL(_ raw: String, feedHost: String?) -> Bool {
        shSetUpdatesIsTrustedAssetUrl(raw: raw, feedHost: feedHost)
    }

    /// Parses a `shasum -a 256` checksum file (`<64-hex>  Vesper-arm64.dmg` or bare `<64-hex>`).
    /// Returns the lowercased 64-character hex digest, or nil if malformed or mismatched filename.
    public static func parseSHA256Checksum(_ content: String, expectedFileName: String = dmgAssetName) -> String? {
        shSetUpdatesParseSha256Checksum(content: content, expectedFileName: expectedFileName)
    }

    /// Extracts a non-empty Apple Developer TeamIdentifier from `codesign -dv --verbose=4` output.
    /// Returns nil for ad-hoc builds (`TeamIdentifier=not set`) or unparseable output.
    public static func parseCodesignTeamIdentifier(_ output: String) -> String? {
        shSetUpdatesParseCodesignTeamId(output: output)
    }

    /// True when the running app is a Developer ID signed `.app` outside read-only volumes/translocation
    /// and the release includes both the DMG and its SHA-256 checksum on trusted HTTPS hosts.
    public static func canInstallInPlace(runningTeamID: String?, bundlePath: String, update: UpdateInfo) -> Bool {
        shSetUpdatesCanInstallInPlace(
            runningTeamId: runningTeamID,
            bundlePath: bundlePath,
            hasDmgUrl: update.dmgURL != nil,
            hasSha256Url: update.sha256URL != nil
        )
    }

    /// Compares this build with the one that last opened the data directory. A downgrade can leave
    /// the database at a newer schema than this build knows; the app warns before starting the stack.
    public static func versionTransition(lastVersion: String?, currentVersion: String) -> VersionTransition {
        switch shSetUpdatesVersionTransition(lastVersion: lastVersion, currentVersion: currentVersion) {
        case "same": return .same
        case "upgrade": return .upgrade
        case "downgrade": return .downgrade
        default: return .firstRun
        }
    }

    /// Checks at most once a day. Times are milliseconds since the epoch.
    public static func isCheckDue(lastCheckedAt: Double?, now: Double, intervalMs: Double = 24 * 60 * 60 * 1000) -> Bool {
        shSetUpdatesIsCheckDue(lastCheckedAt: lastCheckedAt, now: now, intervalMs: intervalMs)
    }

    /// The GitHub repository that publishes Vesper releases.
    public static let releaseRepo = "liamphmurphy/vesper"

    /// The download URL of a file attached to this version's release, e.g. agent-base.erofs for
    /// v0.2.0. Nil for a version that isn't plain semver (a dev build) or a name that isn't a plain file name.
    public static func releaseAssetUrl(version: String, assetName: String, repo: String = releaseRepo) -> String? {
        shSetUpdatesReleaseAssetUrl(version: version, assetName: assetName, repo: repo)
    }
}
