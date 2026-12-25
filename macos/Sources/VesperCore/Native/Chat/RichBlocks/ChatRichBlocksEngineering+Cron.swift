import Foundation
import VesperClient

// MARK: - cron

extension RbCron {
    public typealias Entry = RbCronEntry
    public typealias Schedule = RbCronSchedule

    /// The block's time zone, or `fallback` when it gave none or one that doesn't exist.
    public func timeZone(fallback: TimeZone = .current) -> TimeZone {
        timezone.flatMap(TimeZone.init(identifier:)) ?? fallback
    }
}

// MARK: - Schedule

extension RbCronSchedule {
    // MARK: Matching

    /// The instants a local wall-clock time names: none or one in a DST gap (see
    /// `nextRuns`), two in the repeated hour, one otherwise.
    private func occurrences(year: Int, month: Int, day: Int, hour: Int, minute: Int, calendar: Calendar, fixedTime: Bool) -> [Date] {
        let wanted = DateComponents(year: year, month: month, day: day, hour: hour, minute: minute)
        func isWanted(_ date: Date) -> Bool {
            let c = calendar.dateComponents([.year, .month, .day, .hour, .minute], from: date)
            return c.year == year && c.month == month && c.day == day && c.hour == hour && c.minute == minute
        }
        guard let date = calendar.date(from: wanted), isWanted(date) else {
            guard fixedTime,
                  let dayStart = calendar.date(from: DateComponents(year: year, month: month, day: day)),
                  let jump = calendar.timeZone.nextDaylightSavingTimeTransition(after: dayStart)
            else { return [] }
            return [jump]
        }
        let tz = calendar.timeZone
        let before = tz.secondsFromGMT(for: date.addingTimeInterval(-3 * 3600))
        let after = tz.secondsFromGMT(for: date.addingTimeInterval(3 * 3600))
        guard before != after else { return [date] }
        let shift = TimeInterval(abs(before - after))
        let twins = [date.addingTimeInterval(-shift), date, date.addingTimeInterval(shift)].filter(isWanted)
        return fixedTime ? Array(twins.prefix(1)) : twins
    }
}
