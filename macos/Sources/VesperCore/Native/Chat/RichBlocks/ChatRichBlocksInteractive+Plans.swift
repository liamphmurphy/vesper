import Foundation
import VesperClient

// MARK: - week

/// A few days laid out as hour columns, with fixed events and slots the person can add.
public struct ChatWeekSpec: ChatRichBlockSpec {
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

    /// An all-day item's bar in the strip above the hours, across the shown days it covers.
    public struct AllDayBar: Sendable, Hashable {
        public var itemIndex: Int
        public var firstDay: Int
        public var lastDay: Int
        /// The bar's row in the strip, so all-day items on the same days stack instead of overlapping.
        public var lane: Int
    }

    /// One item's piece of one day, placed side by side with whatever it overlaps.
    public struct Block: Sendable, Hashable {
        public var itemIndex: Int
        public var day: Int
        /// Wall-clock minutes into the day in the block's zone, so a DST-change day still lines up
        /// with the hour rows; 1440 for a piece that runs to midnight.
        public var startMinute: Double
        public var endMinute: Double
        public var column: Int
        public var columnCount: Int
    }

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

    public static func parse(_ code: String) -> Result<ChatWeekSpec, ChatVisualizationError> {
        parse(code, defaultTimeZone: .current)
    }

    /// Parses with `defaultTimeZone` standing in for a missing or unknown `timezone`. The Rust core
    /// reads the fence body; dates need the zone database and the calendar, so they're placed here.
    static func parse(_ code: String, defaultTimeZone: TimeZone) -> Result<ChatWeekSpec, ChatVisualizationError> {
        RustRichBlock.parse { try parseRbWeek(source: code) }
            .flatMap { layOut($0, defaultTimeZone: defaultTimeZone) }
    }

    private static func layOut(_ week: RbWeek, defaultTimeZone: TimeZone) -> Result<ChatWeekSpec, ChatVisualizationError> {
        let zone = week.timeZone.flatMap(TimeZone.init(identifier:)) ?? defaultTimeZone
        let calendar = ActDay.gregorian(zone)
        let dayText = String(week.start.prefix(10))
        guard let first = ActDay.date(dayText, calendar: calendar) else {
            return .failure(ChatVisualizationError("This week block's start isn't a yyyy-MM-dd date."))
        }
        let days = Int(week.days)

        let bounds = (0...days).compactMap { calendar.date(byAdding: .day, value: $0, to: first) }
        var items: [Item] = []
        let lists: [(String, [RbWeekEntry], Bool)] = [("e", week.events, false), ("s", week.suggestions, true)]
        for (prefix, entries, isSuggestion) in lists {
            for entry in entries {
                guard let span = span(entry, calendar: calendar),
                      let lo = bounds.first, let hi = bounds.last, span.start < hi, span.end > lo
                else { continue }
                items.append(Item(
                    id: "\(prefix)\(entry.index)", title: entry.title, start: span.start, end: span.end,
                    note: entry.note, isSuggestion: isSuggestion, allDay: span.allDay
                ))
            }
        }
        return .success(ChatWeekSpec(
            title: week.title,
            start: ActDay.string(first, calendar: calendar),
            days: days,
            timeZoneID: zone.identifier,
            dayStartHour: Int(week.dayStartHour),
            dayEndHour: Int(week.dayEndHour),
            items: items,
            dayBlocks: layout(items: items, dayBounds: bounds, calendar: calendar),
            allDayBars: allDayBars(items: items, dayBounds: bounds)
        ))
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
                    itemIndex: i, day: day,
                    startMinute: startMinute, endMinute: endMinute,
                    column: 0, columnCount: 1
                )
            }
            return assignColumns(blocks)
        }
    }

    /// Greedy columns: blocks that overlap, directly or through a chain, share a group as wide as
    /// its most columns; each block takes the first column free at its start.
    static func assignColumns(_ input: [Block]) -> [Block] {
        var blocks = input.sorted { ($0.startMinute, -$0.endMinute, $0.itemIndex) < ($1.startMinute, -$1.endMinute, $1.itemIndex) }
        var group: [Int] = []
        var columnEnds: [Double] = []
        var groupEnd = -Double.infinity
        func closeGroup() {
            for i in group { blocks[i].columnCount = columnEnds.count }
            group = []
            columnEnds = []
        }
        for i in blocks.indices {
            if blocks[i].startMinute >= groupEnd { closeGroup() }
            if let free = columnEnds.firstIndex(where: { $0 <= blocks[i].startMinute }) {
                blocks[i].column = free
                columnEnds[free] = blocks[i].endMinute
            } else {
                blocks[i].column = columnEnds.count
                columnEnds.append(blocks[i].endMinute)
            }
            group.append(i)
            groupEnd = i == group.first ? blocks[i].endMinute : max(groupEnd, blocks[i].endMinute)
        }
        closeGroup()
        return blocks
    }

    /// One bar per all-day item, clipped to the shown days. Each takes the first lane free on all
    /// of its days, longer bars first.
    static func allDayBars(items: [Item], dayBounds: [Date]) -> [AllDayBar] {
        guard dayBounds.count >= 2 else { return [] }
        let days = 0..<(dayBounds.count - 1)
        var bars = items.enumerated().compactMap { i, item -> AllDayBar? in
            guard item.allDay,
                  let first = days.first(where: { dayBounds[$0 + 1] > item.start }),
                  let last = days.last(where: { dayBounds[$0] < item.end }),
                  first <= last
            else { return nil }
            return AllDayBar(itemIndex: i, firstDay: first, lastDay: last, lane: 0)
        }
        bars.sort { ($0.firstDay, -$0.lastDay, $0.itemIndex) < ($1.firstDay, -$1.lastDay, $1.itemIndex) }
        var laneLastDays: [Int] = []
        for i in bars.indices {
            if let free = laneLastDays.firstIndex(where: { $0 < bars[i].firstDay }) {
                bars[i].lane = free
                laneLastDays[free] = bars[i].lastDay
            } else {
                bars[i].lane = laneLastDays.count
                laneLastDays.append(bars[i].lastDay)
            }
        }
        return bars
    }

    // MARK: Derived

    /// Rows in the all-day strip; 0 hides it.
    public var allDayLaneCount: Int { (allDayBars.map(\.lane).max() ?? -1) + 1 }

    /// The hours drawn: the block's day hours, widened to fit every item.
    public var visibleHours: (start: Int, end: Int) {
        let all = dayBlocks.flatMap { $0 }
        let earliest = all.map(\.startMinute).min().map { Int(($0 / 60).rounded(.down)) } ?? dayStartHour
        let latest = all.map(\.endMinute).max().map { Int(($0 / 60).rounded(.up)) } ?? dayEndHour
        return (max(0, min(dayStartHour, earliest)), min(24, max(dayEndHour, latest)))
    }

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

    /// An hour row's label: "9 AM", "12 PM".
    public static func hourLabel(_ hour: Int) -> String {
        let h = ((hour % 24) + 24) % 24
        return "\(h % 12 == 0 ? 12 : h % 12) \(h < 12 ? "AM" : "PM")"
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
            let allDayLines = allDayBars.filter { $0.firstDay == day }.map { line(items[$0.itemIndex]) }
            let timedLines = firstPieces.sorted { $0.startMinute < $1.startMinute }.map { line(items[$0.itemIndex]) }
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

extension RbRecipeStep {
    /// The step timer's length, nil when the step has none.
    public var timerSeconds: TimeInterval? {
        guard let minutes, minutes > 0 else { return nil }
        return minutes * 60
    }
}

/// Ingredients that scale with the servings, steps with timers, and nutrition per serving.
public struct ChatRecipeSpec: ChatRichBlockSpec {
    public typealias Ingredient = RbRecipeIngredient
    public typealias Step = RbRecipeStep
    public typealias Nutrient = RbRecipeNutrient

    public var title: String?
    public var servings: Int?
    public var prepMinutes: Int?
    public var cookMinutes: Int?
    public var tags: [String]
    public var ingredients: [Ingredient]
    public var steps: [Step]
    public var nutrition: [Nutrient]

    public static func parse(_ code: String) -> Result<ChatRecipeSpec, ChatVisualizationError> {
        RustRichBlock.parse({ try parseRbRecipe(source: code) }, map: { recipe in
            ChatRecipeSpec(
                title: recipe.title,
                servings: recipe.servings.map { Int($0) },
                prepMinutes: recipe.prepMinutes.map { Int($0) },
                cookMinutes: recipe.cookMinutes.map { Int($0) },
                tags: recipe.tags,
                ingredients: recipe.ingredients,
                steps: recipe.steps,
                nutrition: recipe.nutrition
            )
        })
    }

    // MARK: Scaling

    /// How much each quantity is multiplied by when cooking for `servings`.
    public func scale(for servings: Int) -> Double {
        guard let base = self.servings, base > 0, servings > 0 else { return 1 }
        return Double(servings) / Double(base)
    }

    /// A quantity as a cook would write it: eighths, thirds and quarters as ⅛ ¼ ⅓ ⅜ ½ ⅝ ⅔ ¾ ⅞ and
    /// mixed numbers like 1½ for small amounts close to one; otherwise at most one decimal, or two
    /// significant digits under 1 so a pinch scaled down never reads "0".
    public static func formatQuantity(_ value: Double) -> String {
        guard value.isFinite, value > 0 else { return "0" }
        let glyphs: [(Double, String)] = [
            (0.125, "⅛"), (0.25, "¼"), (1.0 / 3, "⅓"), (0.375, "⅜"), (0.5, "½"),
            (0.625, "⅝"), (2.0 / 3, "⅔"), (0.75, "¾"), (0.875, "⅞"),
        ]
        let tolerance = 0.03
        // Tighter than `tolerance`: eighths sit close together, and 0.1 or 2.4 shouldn't snap to one.
        let glyphTolerance = 0.02
        if value < 10 {
            let whole = value.rounded(.down)
            let fraction = value - whole
            if whole > 0, fraction < tolerance { return ActNumber.format(whole) }
            if fraction > 1 - tolerance { return ActNumber.format(whole + 1) }
            if let glyph = glyphs.min(by: { abs($0.0 - fraction) < abs($1.0 - fraction) }),
               abs(glyph.0 - fraction) < glyphTolerance {
                return whole == 0 ? glyph.1 : "\(ActNumber.format(whole))\(glyph.1)"
            }
        }
        if value < 1 {
            return ActNumber.format(value, decimals: max(2, 1 - Int(log10(value).rounded(.down))))
        }
        return ActNumber.format(value, decimals: 1)
    }

    /// One ingredient for `servings`: "2 cans chickpeas, drained", "1½ onion, diced", "salt, to taste".
    public func line(_ ingredient: Ingredient, servings: Int? = nil) -> String {
        guard let quantity = ingredient.quantity else {
            return [ingredient.item, ingredient.unit].compactMap { $0 }.joined(separator: ", ")
        }
        let amount = Self.formatQuantity(quantity * scale(for: servings ?? self.servings ?? 1))
        return [amount, ingredient.unit, ingredient.item].compactMap { $0 }.joined(separator: " ")
    }

    /// The scaled ingredients as a markdown list to paste into a shopping list.
    public func shoppingList(servings: Int? = nil) -> String {
        var lines: [String] = []
        if let title { lines.append("**\(title)**" + (servings.map { " (\($0) servings)" } ?? "")) }
        lines += ingredients.map { "- [ ] \(line($0, servings: servings))" }
        return lines.joined(separator: "\n")
    }

    public var totalMinutes: Int? {
        guard prepMinutes != nil || cookMinutes != nil else { return nil }
        return (prepMinutes ?? 0) + (cookMinutes ?? 0)
    }

    /// "Calories 420 · Protein 14 g".
    public var nutritionLine: String {
        nutrition.map { "\($0.name) \($0.value)" }.joined(separator: " · ")
    }

    public var markdownFallback: String {
        var meta: [String] = []
        if let servings { meta.append("\(servings) \(servings == 1 ? "serving" : "servings")") }
        if let prepMinutes { meta.append("Prep \(ActClock.minutesLabel(prepMinutes))") }
        if let cookMinutes { meta.append("Cook \(ActClock.minutesLabel(cookMinutes))") }
        if !tags.isEmpty { meta.append(tags.joined(separator: ", ")) }
        var parts: [String] = []
        if !meta.isEmpty { parts.append(meta.joined(separator: " · ")) }
        parts.append("**Ingredients**\n" + ingredients.map { "- \(line($0))" }.joined(separator: "\n"))
        parts.append("**Steps**\n" + steps.enumerated().map { i, step in
            "\(i + 1). \(step.text)" + (step.minutes.map { " (\(ActNumber.format($0, decimals: 1)) min)" } ?? "")
        }.joined(separator: "\n"))
        if !nutrition.isEmpty { parts.append("**Per serving:** \(nutritionLine)") }
        return parts.joined(separator: "\n\n")
    }
}

// MARK: - itinerary

/// A trip as days of timed items, each day with a map of what it pins.
public typealias ChatItinerarySpec = RbItinerary

extension RbItineraryKind: CaseIterable {
    public static let allCases: [RbItineraryKind] = [
        .flight, .train, .car, .stay, .food, .sight, .meeting, .other,
    ]

    public var rawValue: String {
        switch self {
        case .flight: "flight"
        case .train: "train"
        case .car: "car"
        case .stay: "stay"
        case .food: "food"
        case .sight: "sight"
        case .meeting: "meeting"
        case .other: "other"
        }
    }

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

extension RbItineraryItem {
    /// The pin's coordinate when the item has a valid one.
    public var coordinate: (lat: Double, lon: Double)? {
        guard let lat, let lon, (-90...90).contains(lat), (-180...180).contains(lon) else { return nil }
        return (lat, lon)
    }
}

extension RbItineraryDay {
    /// The items with coordinates, in order, for the day's map.
    public var pinned: [RbItineraryItem] { items.filter { $0.coordinate != nil } }
}

extension RbItinerary: ChatRichBlockSpec {
    public typealias Kind = RbItineraryKind
    public typealias Item = RbItineraryItem
    public typealias Day = RbItineraryDay

    public static func parse(_ code: String) -> Result<ChatItinerarySpec, ChatVisualizationError> {
        RustRichBlock.parse { try parseRbItinerary(source: code) }
    }

    /// A day's header: "Fri 12 Mar · Arrive", the raw date when it isn't yyyy-MM-dd, or "Day 2"
    /// from its position as written.
    public func heading(_ index: Int) -> String {
        guard days.indices.contains(index) else { return "Day \(index + 1)" }
        let day = days[index]
        let utc = TimeZone(secondsFromGMT: 0)!
        let date = day.date.map { text in
            ActDay.date(text, calendar: ActDay.gregorian(utc)).map { ActDay.format($0, "EEE d MMM", timeZone: utc) } ?? text
        }
        let parts = [date, day.label].compactMap { $0 }
        return parts.isEmpty ? "Day \(day.number)" : parts.joined(separator: " · ")
    }

    public var markdownFallback: String {
        days.indices.map { i in
            let lines = days[i].items.map { item -> String in
                var line = "- " + (item.time.map { "**\($0)** " } ?? "") + item.title
                if let place = item.place { line += " · \(place)" }
                if let code = item.confirmation { line += " · `\(code)`" }
                if let note = item.note { line += "\n  _\(note)_" }
                return line
            }
            return "**\(heading(i))**\n" + lines.joined(separator: "\n")
        }
        .joined(separator: "\n\n")
    }
}

// MARK: - briefing

/// Editorial hero card(s) for news roundups, digests, highlights, and single-item spotlights.
public typealias ChatBriefingLayout = RbBriefingLayout
public typealias ChatBriefingItem = RbBriefingItem
public typealias ChatBriefingSpec = RbBriefing

extension RbBriefingLayout: CaseIterable {
    public static let allCases: [RbBriefingLayout] = [.hero, .grid]

    public var rawValue: String {
        switch self {
        case .hero: "hero"
        case .grid: "grid"
        }
    }
}

extension RbBriefingItem {
    /// Library/attachment image reference when `image` is a local Vesper ID or `/api/v1/` path.
    public var localImageRef: ChatImageRef? {
        guard let image, !isExternalHTTPURL(image) else { return nil }
        return ChatImageRef.resolve(image)
    }

    /// Direct `http(s)` image URL when `image` points to a remote web image.
    public var externalImageURL: String? {
        guard let image, isExternalHTTPURL(image) else { return nil }
        return image
    }

    /// Concise display host extracted from `source` or `url`.
    public var sourceLabel: String? {
        if let source, !source.isEmpty { return source }
        if let url {
            let host = ChatMediaURL.hostLabel(url)
            if !host.isEmpty { return host }
        }
        return nil
    }

    private func isExternalHTTPURL(_ raw: String) -> Bool {
        let lower = raw.lowercased()
        return lower.hasPrefix("https://") || lower.hasPrefix("http://")
    }
}

extension RbBriefing: ChatRichBlockSpec {
    public typealias Layout = RbBriefingLayout
    public typealias Item = RbBriefingItem

    public static func parse(_ code: String) -> Result<ChatBriefingSpec, ChatVisualizationError> {
        RustRichBlock.parse { try parseRbBriefing(source: code) }
    }

    public var markdownFallback: String {
        var lines: [String] = []
        if let title { lines.append("**\(title)**") }
        if let subtitle { lines.append("_\(subtitle)_") }
        if !lines.isEmpty { lines.append("") }
        for (idx, item) in items.enumerated() {
            let prefix = items.count > 1 ? "\(idx + 1). " : ""
            var header = "\(prefix)**\(item.headline)**"
            let metaParts = [item.tag, item.sourceLabel, item.meta]
                .compactMap { $0 }
                .filter { !$0.isEmpty }
            if !metaParts.isEmpty {
                header += " · \(metaParts.joined(separator: " · "))"
            }
            lines.append(header)
            if let summary = item.summary {
                lines.append("   \(summary)")
            }
            for point in item.highlights {
                lines.append("   - \(point)")
            }
            if let url = item.url {
                lines.append("   [\(item.sourceLabel ?? url)](\(url))")
            }
        }
        return lines.joined(separator: "\n")
    }
}
