import Foundation
import VesperClient

// MARK: - week

/// A few days laid out as hour columns, with fixed events and slots the person can add.
public struct ChatWeekSpec: Sendable, Equatable, Hashable {
    public struct Item: Sendable, Hashable, Identifiable {
        /// "e0" for the first event, "s0" for the first suggestion: the key an added slot is stored under.
        public var id: String
        public var title: String
        public var start: Date
        public var end: Date
        public var note: String?
        public var isSuggestion: Bool
        /// Drawn in the strip above the hours instead of on them; `start` and `end` are midnights.
        public var allDay: Bool
    }

    public typealias AllDayBar = RbWeekAllDayBar
    public typealias Block = RbWeekBlock

    public var title: String?
    /// The first day, yyyy-MM-dd.
    public var start: String
    public var days: Int
    public var timeZoneID: String
    public var dayStartHour: Int
    public var dayEndHour: Int
    public var items: [Item]
    /// The laid-out timed blocks, one list per shown day.
    public var dayBlocks: [[Block]]
    public var allDayBars: [AllDayBar]

    public var timeZone: TimeZone { TimeZone(identifier: timeZoneID) ?? .current }
    var calendar: Calendar { ActDay.gregorian(timeZone) }

    /// The week the Rust core read (`rust/crates/client/vesper-client-rich-blocks/src/interactive/week.rs`)
    /// laid out with `defaultTimeZone` standing in for a missing or unknown `timezone`. Dates need
    /// the zone database and the calendar, so they're placed here; nil only for a start that isn't
    /// a day, which the parser already refuses.
    public init?(_ week: RbWeek, defaultTimeZone: TimeZone = .current) {
        let zone = week.timeZone.flatMap(TimeZone.init(identifier:)) ?? defaultTimeZone
        let calendar = ActDay.gregorian(zone)
        guard let first = ActDay.date(String(week.start.prefix(10)), calendar: calendar) else { return nil }
        let days = Int(week.days)

        let bounds = (0...days).compactMap { calendar.date(byAdding: .day, value: $0, to: first) }
        var items: [Item] = []
        let lists: [(String, [RbWeekEntry], Bool)] = [("e", week.events, false), ("s", week.suggestions, true)]
        for (prefix, entries, isSuggestion) in lists {
            for entry in entries {
                guard let span = Self.span(entry, calendar: calendar),
                      let lo = bounds.first, let hi = bounds.last, span.start < hi, span.end > lo
                else { continue }
                items.append(Item(
                    id: "\(prefix)\(entry.index)", title: entry.title, start: span.start, end: span.end,
                    note: entry.note, isSuggestion: isSuggestion, allDay: span.allDay
                ))
            }
        }
        title = week.title
        start = ActDay.string(first, calendar: calendar)
        self.days = days
        timeZoneID = zone.identifier
        dayStartHour = Int(week.dayStartHour)
        dayEndHour = Int(week.dayEndHour)
        self.items = items
        dayBlocks = Self.layout(items: items, dayBounds: bounds, calendar: calendar)
        allDayBars = Self.allDayBars(items: items, dayBounds: bounds)
    }

    /// An item's start and end, and whether it's all-day. It's all-day when it says so (`allDay`),
    /// when its start is a bare date, or when it runs from one midnight to a later one, which is
    /// how an all-day event reads as times. All-day items cover whole days: a bare end date
    /// includes that day, and with no end the item is the start's day alone.
    static func span(_ entry: RbWeekEntry, calendar: Calendar) -> (start: Date, end: Date, allDay: Bool)? {
        let zone = calendar.timeZone
        let startText = entry.start
        let endText = entry.end
        let startDay = ActDay.date(startText, calendar: calendar)
        if startDay != nil || entry.allDay {
            guard let s = startDay ?? localTime(startText, timeZone: zone).map(calendar.startOfDay(for:)) else { return nil }
            let end: Date?
            if let endText {
                if let endDay = ActDay.date(endText, calendar: calendar) {
                    end = calendar.date(byAdding: .day, value: 1, to: endDay)
                } else if let t = localTime(endText, timeZone: zone) {
                    let midnight = calendar.startOfDay(for: t)
                    end = t == midnight ? t : calendar.date(byAdding: .day, value: 1, to: midnight)
                } else {
                    return nil
                }
            } else {
                end = calendar.date(byAdding: .day, value: 1, to: s)
            }
            guard let e = end, e > s else { return nil }
            return (s, e, true)
        }
        guard let s = localTime(startText, timeZone: zone),
              let e = endText.flatMap({ localTime($0, timeZone: zone) }),
              e > s
        else { return nil }
        let midnightToMidnight = calendar.startOfDay(for: s) == s && calendar.startOfDay(for: e) == e
        return (s, e, midnightToMidnight)
    }

    /// A local date-time ("2026-12-08T13:00", seconds or a space allowed) in `timeZone`; a time
    /// with its own offset is taken as written.
    static func localTime(_ text: String, timeZone: TimeZone) -> Date? {
        let trimmed = text.trimmingCharacters(in: .whitespaces)
        let iso = ISO8601DateFormatter()
        iso.formatOptions = [.withInternetDateTime]
        if let d = iso.date(from: trimmed) { return d }
        iso.formatOptions = [.withInternetDateTime, .withFractionalSeconds]
        if let d = iso.date(from: trimmed) { return d }
        let formatter = DateFormatter()
        formatter.locale = ActDay.posix
        formatter.calendar = ActDay.gregorian(timeZone)
        formatter.timeZone = timeZone
        for pattern in ["yyyy-MM-dd'T'HH:mm", "yyyy-MM-dd'T'HH:mm:ss", "yyyy-MM-dd HH:mm", "yyyy-MM-dd HH:mm:ss"] {
            formatter.dateFormat = pattern
            if let d = formatter.date(from: trimmed) { return d }
        }
        return nil
    }

    /// Clips each timed item to the days it touches (an event past midnight continues the next day)
    /// and sets overlapping blocks side by side. All-day items go in `allDayBars` instead, so they
    /// don't stretch the hours to a full day.
    static func layout(items: [Item], dayBounds: [Date], calendar: Calendar) -> [[Block]] {
        guard dayBounds.count >= 2 else { return [] }
        // The wall clock rather than seconds since midnight: a 23- or 25-hour day would otherwise
        // shift every block after the change by an hour against its label.
        func wallMinute(_ date: Date) -> Double {
            let c = calendar.dateComponents([.hour, .minute, .second], from: date)
            return Double((c.hour ?? 0) * 60 + (c.minute ?? 0)) + Double(c.second ?? 0) / 60
        }
        return (0..<(dayBounds.count - 1)).map { day in
            let lo = dayBounds[day], hi = dayBounds[day + 1]
            let blocks = items.enumerated().compactMap { i, item -> Block? in
                guard !item.allDay else { return nil }
                let s = max(item.start, lo), e = min(item.end, hi)
                guard e > s else { return nil }
                let startMinute = s == lo ? 0 : wallMinute(s)
                // The repeated hour of a fall-back day can put the end's wall clock before the start's.
                let endMinute = e == hi ? 1440 : max(startMinute, wallMinute(e))
                return Block(
                    itemIndex: Int64(i), day: Int64(day),
                    startMinute: startMinute, endMinute: endMinute,
                    column: 0, columnCount: 1
                )
            }
            return rbWeekAssignColumns(blocks: blocks)
        }
    }

    /// One bar per all-day item, clipped to the shown days.
    static func allDayBars(items: [Item], dayBounds: [Date]) -> [AllDayBar] {
        guard dayBounds.count >= 2 else { return [] }
        let days = 0..<(dayBounds.count - 1)
        let bars = items.enumerated().compactMap { i, item -> AllDayBar? in
            guard item.allDay,
                  let first = days.first(where: { dayBounds[$0 + 1] > item.start }),
                  let last = days.last(where: { dayBounds[$0] < item.end }),
                  first <= last
            else { return nil }
            return AllDayBar(itemIndex: Int64(i), firstDay: Int64(first), lastDay: Int64(last), lane: 0)
        }
        return rbWeekAssignLanes(bars: bars)
    }

    // MARK: Derived

    /// Rows in the all-day strip; 0 hides it.
    public var allDayLaneCount: Int { Int((allDayBars.map(\.lane).max() ?? -1) + 1) }

    /// Midnight starting shown day `index`.
    public func dayStart(_ index: Int) -> Date {
        let cal = calendar
        let first = ActDay.date(start, calendar: cal) ?? Date(timeIntervalSince1970: 0)
        return cal.date(byAdding: .day, value: index, to: first) ?? first
    }

    /// The shown day containing `date`, nil outside the range (for highlighting today).
    public func dayIndex(containing date: Date) -> Int? {
        (0..<days).first { date >= dayStart($0) && date < dayStart($0 + 1) }
    }

    /// A column header: "Mon 7".
    public func dayLabel(_ index: Int) -> String {
        ActDay.format(dayStart(index), "EEE d", timeZone: timeZone)
    }

    /// A full day: "Mon 7 Dec".
    public func longDayLabel(_ index: Int) -> String {
        ActDay.format(dayStart(index), "EEE d MMM", timeZone: timeZone)
    }

    /// An item's times in the block's zone: "1:00 PM – 3:00 PM", "All day" or "All day, Fri 11 – Sun 13".
    public func timeRange(_ item: Item) -> String {
        if item.allDay {
            let lastDay = item.end.addingTimeInterval(-1)
            if calendar.isDate(item.start, inSameDayAs: lastDay) { return "All day" }
            return "All day, \(ActDay.format(item.start, "EEE d", timeZone: timeZone)) – \(ActDay.format(lastDay, "EEE d", timeZone: timeZone))"
        }
        let s = ActDay.format(item.start, "h:mm a", timeZone: timeZone)
        let sameDay = calendar.isDate(item.start, inSameDayAs: item.end)
        let e = ActDay.format(item.end, sameDay ? "h:mm a" : "EEE h:mm a", timeZone: timeZone)
        return "\(s) – \(e)"
    }

    public var markdownFallback: String {
        var sections: [String] = []
        func line(_ item: Item) -> String {
            var line = "- \(timeRange(item)) · \(item.isSuggestion ? "_Suggested:_ " : "")\(item.title)"
            if let note = item.note { line += " (\(note))" }
            return line
        }
        for day in 0..<days {
            let firstPieces = dayBlocks.indices.contains(day)
                ? dayBlocks[day].filter { block in
                    // List an item once, on the first shown day it touches.
                    !dayBlocks[..<day].contains { $0.contains { $0.itemIndex == block.itemIndex } }
                }
                : []
            let allDayLines = allDayBars.filter { Int($0.firstDay) == day }.map { line(items[Int($0.itemIndex)]) }
            let timedLines = firstPieces.sorted { $0.startMinute < $1.startMinute }.map { line(items[Int($0.itemIndex)]) }
            let lines = allDayLines + timedLines
            guard !lines.isEmpty else { continue }
            sections.append("**\(longDayLabel(day))**\n" + lines.joined(separator: "\n"))
        }
        if sections.isEmpty {
            return "_Nothing scheduled from \(longDayLabel(0)) to \(longDayLabel(days - 1))._"
        }
        return sections.joined(separator: "\n\n")
    }
}

// MARK: - recipe

/// Ingredients that scale with the servings, steps with timers, and nutrition per serving.
public typealias ChatRecipeSpec = RbRecipe

extension RbRecipe {
    public typealias Ingredient = RbRecipeIngredient
    public typealias Step = RbRecipeStep
    public typealias Nutrient = RbRecipeNutrient
}

// MARK: - itinerary

/// A trip as days of timed items, each day with a map of what it pins.
public typealias ChatItinerarySpec = RbItinerary

extension RbItineraryKind {
    public var symbol: String {
        switch self {
        case .flight: "airplane"
        case .train: "tram.fill"
        case .car: "car.fill"
        case .stay: "bed.double.fill"
        case .food: "fork.knife"
        case .sight: "binoculars.fill"
        case .meeting: "person.2.fill"
        case .other: "mappin"
        }
    }
}

extension RbItinerary {
    public typealias Kind = RbItineraryKind
    public typealias Item = RbItineraryItem
    public typealias Day = RbItineraryDay
}

// MARK: - briefing

/// Editorial hero card(s) for news roundups, digests, highlights, and single-item spotlights.
public typealias ChatBriefingLayout = RbBriefingLayout
public typealias ChatBriefingItem = RbBriefingItem
public typealias ChatBriefingSpec = RbBriefing

extension RbBriefingItem {
    /// Library/attachment image reference when `image` is a local Vesper ID or `/api/v1/` path.
    public var localImageRef: ChatImageRef? {
        guard let image, externalImageUrl() == nil else { return nil }
        return ChatImageRef.resolve(image)
    }
}

extension RbBriefing {
    public typealias Layout = RbBriefingLayout
    public typealias Item = RbBriefingItem
}
