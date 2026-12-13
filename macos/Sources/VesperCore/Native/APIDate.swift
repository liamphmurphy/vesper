import Foundation
import VesperClient

/// The API's timestamps: RFC 3339, with or without fractional seconds (the server writes both).
/// Backed by the Rust core (`shell/nav/api_date.rs`).
public enum APIDate {
    nonisolated(unsafe) private static let fractional: ISO8601DateFormatter = {
        let f = ISO8601DateFormatter()
        f.formatOptions = [.withInternetDateTime, .withFractionalSeconds]
        return f
    }()

    nonisolated(unsafe) private static let whole: ISO8601DateFormatter = {
        let f = ISO8601DateFormatter()
        f.formatOptions = [.withInternetDateTime]
        return f
    }()

    private static let lock = NSLock()

    /// Nil for an empty or unparsable string. The server may write nanoseconds; ISO8601DateFormatter takes
    /// at most milliseconds, so longer fractions are trimmed first.
    public static func parse(_ string: String?) -> Date? {
        guard let string, !string.isEmpty else { return nil }
        if let fast = parseRFC3339(string) { return fast }
        let trimmed = trimFraction(string)
        return lock.withLock { fractional.date(from: trimmed) ?? whole.date(from: trimmed) }
    }

    /// The exact shape the server writes, `2006-01-02T15:04:05[.fff…](Z|±07:00)`, parsed in Rust.
    static func parseRFC3339(_ string: String) -> Date? {
        shNavParseRfc3339(input: string).map { Date(timeIntervalSince1970: $0) }
    }

    /// Seconds since 1970, or 0 for an unparsable time (sorts first, like the web's Date.parse NaN guard).
    public static func epoch(_ string: String?) -> TimeInterval {
        parse(string)?.timeIntervalSince1970 ?? 0
    }

    static func trimFraction(_ s: String) -> String {
        shNavTrimFraction(input: s)
    }

    /// "42m", "1h 5m", "3d": how long since `iso` (web lib/inbox.ts `waited`).
    public static func waited(_ iso: String, now: Date = Date()) -> String {
        shNavWaited(epochSecs: epoch(iso), nowSecs: now.timeIntervalSince1970)
    }

    /// An hour or more (web `longWait`): shown in amber.
    public static func longWait(_ iso: String, now: Date = Date()) -> Bool {
        shNavLongWait(epochSecs: epoch(iso), nowSecs: now.timeIntervalSince1970)
    }

    /// "40s", "3m", "1h 12m": from `iso` to `end` or now (web lib/format.ts `duration`).
    public static func duration(since iso: String, until end: String? = nil, now: Date = Date()) -> String {
        let to = end.map(epoch) ?? now.timeIntervalSince1970
        return shNavDuration(sinceSecs: epoch(iso), untilSecs: to)
    }
}
