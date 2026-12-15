import Foundation
import Testing
@testable import VesperCore

@Suite("week block layout")
struct ChatWeekSpecTests {
    private let zone = TimeZone(identifier: "America/Los_Angeles")!

    /// An all-day event written as times, 00:00 to the next 00:00, with no `allDay` flag, goes in
    /// the all-day strip. On the hours it would widen the grid to 0–24 and open scrolled to midnight.
    @Test("a midnight-to-midnight entry without allDay is drawn as all-day")
    func midnightToMidnightIsAllDay() throws {
        let code = #"""
        {"start":"2026-12-07","days":3,"timezone":"America/Los_Angeles",
         "events":[{"title":"Offsite","start":"2026-12-08T00:00","end":"2026-12-09T00:00"},
                   {"title":"Standup","start":"2026-12-08T09:30","end":"2026-12-08T09:45"}]}
        """#
        let spec = try #require(ChatWeekSpec(parseRbWeek(source: code), defaultTimeZone: zone))

        let offsite = try #require(spec.items.firstIndex { $0.title == "Offsite" })
        #expect(spec.items[offsite].allDay)
        #expect(spec.allDayBars.map(\.itemIndex) == [Int64(offsite)])
        #expect(spec.allDayBars.first?.firstDay == 1)
        #expect(spec.allDayBars.first?.lastDay == 1)
        #expect(!spec.dayBlocks.joined().contains { Int($0.itemIndex) == offsite })

        let standup = try #require(spec.items.firstIndex { $0.title == "Standup" })
        #expect(!spec.items[standup].allDay)
        #expect(spec.dayBlocks[1].map(\.itemIndex) == [Int64(standup)])
    }
}
