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
