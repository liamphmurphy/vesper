import Foundation
import VesperClient

/// Origin checks for the page bridge: scheme, host and port must match the Vesper server's.
/// 127.0.0.1, localhost and ::1 are treated as the same host (as routing.ts).
public enum BridgeOrigin {
    public static func defaultPort(forScheme scheme: String) -> Int {
        Int(shBrDefaultPort(scheme: scheme))
    }

    /// Lowercases and folds loopback names together.
    public static func normalizedHost(_ host: String) -> String {
        shBrNormalizedHost(host: host)
    }

    /// `port` 0 or nil means the scheme's default (WKSecurityOrigin reports 0 for it).
    public static func matches(scheme: String, host: String, port: Int?, base: URL) -> Bool {
        guard let baseScheme = base.scheme, let baseHost = base.host else { return false }
        return shBrOriginMatches(
            scheme: scheme,
            host: host,
            port: port.map(Int64.init),
            baseScheme: baseScheme,
            baseHost: baseHost,
            basePort: base.port.map(Int64.init)
        )
    }

    public static func matches(url: URL, base: URL) -> Bool {
        guard let scheme = url.scheme, let host = url.host else { return false }
        return matches(scheme: scheme, host: host, port: url.port, base: base)
    }
}
