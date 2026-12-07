import Foundation
import VesperClient

/// Display formats for API timestamps (web lib/format.ts), in the viewer's locale and time zone.
/// Classification logic is backed by the Rust core (`shell/nav/api_date.rs`).
extension APIDate {
    /// Timeline style (web `timelineTime`): "just now", "12m ago", "10:48" today, "Oct 31, 09:12"
    /// within a month, "Oct 30" before that.
    public static func timeline(_ iso: String, now: Date = Date(), calendar: Calendar = .current, locale: Locale = .current) -> String {
        guard let date = parse(iso) else { return "" }
        let elapsed = now.timeIntervalSince(date)
        let sameDay = calendar.isDate(date, inSameDayAs: now)
        switch shNavTimelineFormat(elapsedSecs: elapsed, sameDay: sameDay) {
        case .literal(let text):
            return text
        case .timeOnly:
            return format(date, "HH:mm", calendar: calendar, locale: locale)
        case .dayAndTime:
            let day = format(date, "MMM d", calendar: calendar, locale: locale)
            let time = format(date, "HH:mm", calendar: calendar, locale: locale)
            return "\(day), \(time)"
        case .dayOnly:
            return format(date, "MMM d", calendar: calendar, locale: locale)
        }
    }

    /// List-row style (web `shortAgo`): "now", "12m", "5h", "Fri", "Oct 30".
    public static func shortAgo(_ iso: String, now: Date = Date(), calendar: Calendar = .current, locale: Locale = .current) -> String {
        guard let date = parse(iso) else { return "" }
        let elapsed = now.timeIntervalSince(date)
        switch shNavShortAgoFormat(elapsedSecs: elapsed) {
        case .literal(let text):
            return text
        case .weekday:
            return format(date, "EEE", calendar: calendar, locale: locale)
        case .monthDay:
            return format(date, "MMM d", calendar: calendar, locale: locale)
        }
    }

    /// Building a `DateFormatter` costs ~115 µs, and chat rows format a timestamp on every body
    /// evaluation, so formatters are kept per template, calendar, time zone and locale.
    nonisolated(unsafe) private static var formatters: [String: DateFormatter] = [:]
    private static let formattersLock = NSLock()

    private static func format(_ date: Date, _ template: String, calendar: Calendar, locale: Locale) -> String {
        let key = "\(template)|\(calendar.identifier)|\(calendar.timeZone.identifier)|\(locale.identifier)"
        return formattersLock.withLock {
            let formatter = formatters[key] ?? {
                let formatter = DateFormatter()
                formatter.calendar = calendar
                formatter.timeZone = calendar.timeZone
                formatter.locale = locale
                formatter.setLocalizedDateFormatFromTemplate(template)
                formatters[key] = formatter
                return formatter
            }()
            return formatter.string(from: date)
        }
    }
}
