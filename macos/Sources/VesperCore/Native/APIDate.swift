import Foundation

/// The API's timestamps: RFC 3339, with or without fractional seconds (Go writes both).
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

    /// Nil for an empty or unparsable string. Go may write nanoseconds; ISO8601DateFormatter takes
    /// at most milliseconds, so longer fractions are trimmed first.
    public static func parse(_ string: String?) -> Date? {
        guard let string, !string.isEmpty else { return nil }
        if let fast = parseRFC3339(string) { return fast }
        let trimmed = trimFraction(string)
        return lock.withLock { fractional.date(from: trimmed) ?? whole.date(from: trimmed) }
    }

    /// The exact shape Go writes, `2006-01-02T15:04:05[.fff…](Z|±07:00)`, parsed by hand.
    /// `ISO8601DateFormatter` costs ~40 µs a call behind a lock, and the chat page folds every run
    /// event's timestamp on each view evaluation, so 1,000 events stalled the main thread ~40 ms.
    /// Matches the formatter path: fractions are truncated to milliseconds. Anything else
    /// (leap seconds, lowercase separators, other layouts) returns nil and falls back to the formatter.
    static func parseRFC3339(_ string: String) -> Date? {
        let parsed: Date?? = string.utf8.withContiguousStorageIfAvailable { b -> Date? in
            func digits(_ at: Int, _ count: Int) -> Int? {
                guard at + count <= b.count else { return nil }
                var value = 0
                for i in at..<(at + count) {
                    let d = Int(b[i]) - 48
                    guard d >= 0 && d <= 9 else { return nil }
                    value = value * 10 + d
                }
                return value
            }
            guard b.count >= 20,
                  b[4] == UInt8(ascii: "-"), b[7] == UInt8(ascii: "-"), b[10] == UInt8(ascii: "T"),
                  b[13] == UInt8(ascii: ":"), b[16] == UInt8(ascii: ":"),
                  let year = digits(0, 4), let month = digits(5, 2), let day = digits(8, 2),
                  let hour = digits(11, 2), let minute = digits(14, 2), let second = digits(17, 2),
                  (1...12).contains(month), day >= 1, day <= daysIn(month: month, year: year),
                  hour <= 23, minute <= 59, second <= 59 else { return nil }

            var i = 19
            var millis = 0
            if b[i] == UInt8(ascii: ".") {
                i += 1
                let start = i
                while i < b.count, b[i] >= 48, b[i] <= 57 {
                    if i - start < 3 { millis = millis * 10 + Int(b[i]) - 48 }
                    i += 1
                }
                let count = i - start
                guard count > 0 else { return nil }
                for _ in count..<max(count, 3) { millis *= 10 }
            }

            var offset = 0
            guard i < b.count else { return nil }
            switch b[i] {
            case UInt8(ascii: "Z"):
                i += 1
            case UInt8(ascii: "+"), UInt8(ascii: "-"):
                guard b.count == i + 6, b[i + 3] == UInt8(ascii: ":"),
                      let oh = digits(i + 1, 2), let om = digits(i + 4, 2), oh <= 23, om <= 59 else { return nil }
                offset = (oh * 3600 + om * 60) * (b[i] == UInt8(ascii: "-") ? -1 : 1)
                i += 6
            default:
                return nil
            }
            guard i == b.count else { return nil }

            let seconds = daysFromCivil(year: year, month: month, day: day) * 86_400
                + hour * 3600 + minute * 60 + second - offset
            return Date(timeIntervalSince1970: Double(seconds) + Double(millis) / 1000)
        }
        return parsed ?? nil
    }

    private static func daysIn(month: Int, year: Int) -> Int {
        switch month {
        case 2: (year % 4 == 0 && year % 100 != 0) || year % 400 == 0 ? 29 : 28
        case 4, 6, 9, 11: 30
        default: 31
        }
    }

    /// Days since 1970-01-01 in the proleptic Gregorian calendar (Hinnant's `days_from_civil`).
    private static func daysFromCivil(year: Int, month: Int, day: Int) -> Int {
        let y = month <= 2 ? year - 1 : year
        let era = (y >= 0 ? y : y - 399) / 400
        let yoe = y - era * 400
        let doy = (153 * (month + (month > 2 ? -3 : 9)) + 2) / 5 + day - 1
        let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy
        return era * 146_097 + doe - 719_468
    }

    /// Seconds since 1970, or 0 for an unparsable time (sorts first, like the web's Date.parse NaN guard).
    public static func epoch(_ string: String?) -> TimeInterval {
        parse(string)?.timeIntervalSince1970 ?? 0
    }

    static func trimFraction(_ s: String) -> String {
        guard let dot = s.firstIndex(of: ".") else { return s }
        var end = s.index(after: dot)
        while end < s.endIndex, s[end].isNumber { end = s.index(after: end) }
        let digits = s.distance(from: s.index(after: dot), to: end)
        guard digits > 3 else { return s }
        return String(s[..<s.index(dot, offsetBy: 4)]) + s[end...]
    }

    /// "42m", "1h 5m", "3d": how long since `iso` (web lib/inbox.ts `waited`).
    public static func waited(_ iso: String, now: Date = Date()) -> String {
        let minutes = max(0, Int(now.timeIntervalSince1970 - epoch(iso)) / 60)
        if minutes < 1 { return "now" }
        if minutes < 60 { return "\(minutes)m" }
        let hours = minutes / 60
        if hours < 24 { return minutes % 60 != 0 ? "\(hours)h \(minutes % 60)m" : "\(hours)h" }
        return "\(hours / 24)d"
    }

    /// An hour or more (web `longWait`): shown in amber.
    public static func longWait(_ iso: String, now: Date = Date()) -> Bool {
        now.timeIntervalSince1970 - epoch(iso) >= 3600
    }

    /// "40s", "3m", "1h 12m": from `iso` to `end` or now (web lib/format.ts `duration`).
    public static func duration(since iso: String, until end: String? = nil, now: Date = Date()) -> String {
        let to = end.map(epoch) ?? now.timeIntervalSince1970
        let seconds = max(0, Int(to - epoch(iso)))
        let minutes = seconds / 60
        if minutes < 1 { return "\(seconds)s" }
        if minutes < 60 { return "\(minutes)m" }
        return "\(minutes / 60)h \(minutes % 60)m"
    }
}
