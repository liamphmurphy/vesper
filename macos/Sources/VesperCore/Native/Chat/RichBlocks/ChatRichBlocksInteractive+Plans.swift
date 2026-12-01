import Foundation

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

    /// Parses with `defaultTimeZone` standing in for a missing or unknown `timezone`.
    static func parse(_ code: String, defaultTimeZone: TimeZone) -> Result<ChatWeekSpec, ChatVisualizationError> {
        let obj: [String: JSONValue]
        switch ChatRichBlockJSON.object(code, kind: .week) {
        case .success(let o): obj = o
        case .failure(let e): return .failure(e)
        }
        guard let startText = ChatRichBlockJSON.string(obj, "start", "startDate") else {
            return .failure(ChatVisualizationError("A week block needs a start date (yyyy-MM-dd)."))
        }
        let zone = ChatRichBlockJSON.string(obj, "timezone", "timeZone").flatMap(TimeZone.init(identifier:)) ?? defaultTimeZone
        let calendar = ActDay.gregorian(zone)
        let dayText = String(startText.prefix(10))
        guard let first = ActDay.date(dayText, calendar: calendar) else {
            return .failure(ChatVisualizationError("This week block's start isn't a yyyy-MM-dd date."))
        }
        let days = min(7, max(1, ChatRichBlockJSON.int(obj, "days") ?? 7))
        var startHour = min(23, max(0, ChatRichBlockJSON.int(obj, "dayStartHour") ?? 8))
        var endHour = min(24, max(1, ChatRichBlockJSON.int(obj, "dayEndHour") ?? 18))
        if endHour <= startHour { (startHour, endHour) = (8, 18) }

        let bounds = (0...days).compactMap { calendar.date(byAdding: .day, value: $0, to: first) }
        var items: [Item] = []
        for (prefix, key, isSuggestion) in [("e", "events", false), ("s", "suggestions", true)] {
            for (i, raw) in ChatRichBlockJSON.objects(obj, key).enumerated() {
                guard let title = ChatRichBlockJSON.string(raw, "title"),
                      let span = span(raw, calendar: calendar),
                      let lo = bounds.first, let hi = bounds.last, span.start < hi, span.end > lo
                else { continue }
                items.append(Item(
                    id: "\(prefix)\(i)", title: title, start: span.start, end: span.end,
                    note: ChatRichBlockJSON.string(raw, "note"), isSuggestion: isSuggestion, allDay: span.allDay
                ))
            }
        }
        return .success(ChatWeekSpec(
            title: ChatRichBlockJSON.string(obj, "title"),
            start: ActDay.string(first, calendar: calendar),
            days: days,
            timeZoneID: zone.identifier,
            dayStartHour: startHour,
            dayEndHour: endHour,
            items: items,
            dayBlocks: layout(items: items, dayBounds: bounds, calendar: calendar),
            allDayBars: allDayBars(items: items, dayBounds: bounds)
        ))
    }

    /// An item's start and end, and whether it's all-day. It's all-day when it says so (`allDay`),
    /// when its start is a bare date, or when it runs from one midnight to a later one, which is
    /// how an all-day event reads as times. All-day items cover whole days: a bare end date
    /// includes that day, and with no end the item is the start's day alone.
    static func span(_ raw: [String: JSONValue], calendar: Calendar) -> (start: Date, end: Date, allDay: Bool)? {
        let zone = calendar.timeZone
        guard let startText = ChatRichBlockJSON.string(raw, "start") else { return nil }
        let endText = ChatRichBlockJSON.string(raw, "end")
        let startDay = ActDay.date(startText, calendar: calendar)
        if startDay != nil || ChatRichBlockJSON.bool(raw, "allDay", "all_day") == true {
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

/// Ingredients that scale with the servings, steps with timers, and nutrition per serving.
public struct ChatRecipeSpec: ChatRichBlockSpec {
    public struct Ingredient: Sendable, Hashable {
        public var item: String
        /// Scaled with the servings; nil for "salt, to taste".
        public var quantity: Double?
        public var unit: String?

        public init(item: String, quantity: Double? = nil, unit: String? = nil) {
            self.item = item
            self.quantity = quantity
            self.unit = unit
        }
    }

    public struct Step: Sendable, Hashable {
        public var text: String
        public var minutes: Double?

        /// The step timer's length, nil when the step has none.
        public var timerSeconds: TimeInterval? {
            guard let minutes, minutes > 0 else { return nil }
            return minutes * 60
        }
    }

    public struct Nutrient: Sendable, Hashable {
        public var name: String
        public var value: String
    }

    public var title: String?
    public var servings: Int?
    public var prepMinutes: Int?
    public var cookMinutes: Int?
    public var tags: [String]
    public var ingredients: [Ingredient]
    public var steps: [Step]
    public var nutrition: [Nutrient]

    public static func parse(_ code: String) -> Result<ChatRecipeSpec, ChatVisualizationError> {
        let obj: [String: JSONValue]
        switch ChatRichBlockJSON.object(code, kind: .recipe) {
        case .success(let o): obj = o
        case .failure(let e): return .failure(e)
        }
        guard obj["ingredients"]?.arrayVal?.isEmpty == false else {
            return .failure(ChatVisualizationError("A recipe block needs an ingredients list."))
        }
        guard obj["steps"]?.arrayVal?.isEmpty == false else {
            return .failure(ChatVisualizationError("A recipe block needs a steps list."))
        }
        let ingredients = obj["ingredients"]?.arrayVal?.compactMap(ingredient) ?? []
        guard !ingredients.isEmpty else {
            return .failure(ChatVisualizationError("None of this recipe block's ingredients has an item."))
        }
        let steps = (obj["steps"]?.arrayVal ?? []).compactMap { entry -> Step? in
            if let text = entry.trimmedString, !text.isEmpty { return Step(text: text) }
            guard let o = entry.objectVal, let text = ChatRichBlockJSON.string(o, "text") else { return nil }
            return Step(text: text, minutes: ChatRichBlockJSON.number(o, "minutes").flatMap { $0 > 0 ? $0 : nil })
        }
        guard !steps.isEmpty else {
            return .failure(ChatVisualizationError("None of this recipe block's steps has text."))
        }
        return .success(ChatRecipeSpec(
            title: ChatRichBlockJSON.string(obj, "title"),
            servings: ChatRichBlockJSON.int(obj, "servings").flatMap { $0 > 0 ? $0 : nil },
            prepMinutes: ChatRichBlockJSON.int(obj, "prepMinutes").flatMap { $0 > 0 ? $0 : nil },
            cookMinutes: ChatRichBlockJSON.int(obj, "cookMinutes").flatMap { $0 > 0 ? $0 : nil },
            tags: ActJSON.labels(obj, "tags"),
            ingredients: ingredients,
            steps: steps,
            nutrition: nutrition(obj["nutrition"]?.objectVal ?? [:])
        ))
    }

    private static func ingredient(_ entry: JSONValue) -> Ingredient? {
        if let text = entry.trimmedString, !text.isEmpty { return Ingredient(item: text) }
        guard let o = entry.objectVal, let item = ChatRichBlockJSON.string(o, "item", "name") else { return nil }
        var unit = ChatRichBlockJSON.string(o, "unit")
        var quantity = ChatRichBlockJSON.number(o, "quantity", "amount")
        if quantity == nil, let written = ChatRichBlockJSON.string(o, "quantity", "amount") {
            // "1 1/2" scales; "a pinch" stays as written beside the unit.
            quantity = parseQuantity(written)
            if quantity == nil { unit = [written, unit].compactMap { $0 }.joined(separator: " ") }
        }
        return Ingredient(item: item, quantity: quantity.flatMap { $0 > 0 ? $0 : nil }, unit: unit)
    }

    /// "1/2", "1 1/2" or "1.5" as a number.
    static func parseQuantity(_ text: String) -> Double? {
        let parts = text.trimmingCharacters(in: .whitespaces).split(separator: " ")
        guard (1...2).contains(parts.count) else { return nil }
        var total = 0.0
        for part in parts {
            let fraction = part.split(separator: "/")
            if fraction.count == 2, let n = Double(fraction[0]), let d = Double(fraction[1]), d != 0 {
                total += n / d
            } else if let n = Double(part) {
                total += n
            } else {
                return nil
            }
        }
        return total
    }

    /// Nutrition keys in the usual label order, anything else alphabetically after.
    private static func nutrition(_ obj: [String: JSONValue]) -> [Nutrient] {
        let order = ["calories", "kcal", "protein", "carbs", "carbohydrates", "fat", "saturatedfat", "fiber", "sugar", "sodium"]
        func rank(_ key: String) -> Int { order.firstIndex(of: key.lowercased().filter(\.isLetter)) ?? order.count }
        return obj.keys
            .sorted { (rank($0), $0.lowercased()) < (rank($1), $1.lowercased()) }
            .compactMap { key in
                guard let value = ActJSON.text(obj, key) else { return nil }
                return Nutrient(name: key.prefix(1).uppercased() + key.dropFirst(), value: value)
            }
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
public struct ChatItinerarySpec: ChatRichBlockSpec {
    public enum Kind: String, Sendable, Hashable, CaseIterable {
        case flight, train, car, stay, food, sight, meeting, other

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

    public struct Item: Sendable, Hashable {
        public var time: String?
        public var title: String
        public var place: String?
        public var lat: Double?
        public var lon: Double?
        public var kind: Kind
        public var confirmation: String?
        public var note: String?

        /// The pin's coordinate when the item has a valid one.
        public var coordinate: (lat: Double, lon: Double)? {
            guard let lat, let lon, (-90...90).contains(lat), (-180...180).contains(lon) else { return nil }
            return (lat, lon)
        }
    }

    public struct Day: Sendable, Hashable {
        /// The day's 1-based position as written, so dropping an empty day doesn't renumber the
        /// undated ones after it.
        public var number: Int
        public var date: String?
        public var label: String?
        public var items: [Item]

        /// The items with coordinates, in order, for the day's map.
        public var pinned: [Item] { items.filter { $0.coordinate != nil } }
    }

    public var title: String?
    public var days: [Day]

    public static func parse(_ code: String) -> Result<ChatItinerarySpec, ChatVisualizationError> {
        let obj: [String: JSONValue]
        switch ChatRichBlockJSON.object(code, kind: .itinerary) {
        case .success(let o): obj = o
        case .failure(let e): return .failure(e)
        }
        let raws = ChatRichBlockJSON.objects(obj, "days")
        guard !raws.isEmpty else {
            return .failure(ChatVisualizationError("An itinerary block needs a days list."))
        }
        let days = raws.enumerated().compactMap { position, raw -> Day? in
            let items = ChatRichBlockJSON.objects(raw, "items").compactMap { o -> Item? in
                guard let title = ChatRichBlockJSON.string(o, "title") else { return nil }
                return Item(
                    time: ActJSON.text(o, "time"),
                    title: title,
                    place: ChatRichBlockJSON.string(o, "place", "location"),
                    lat: ChatRichBlockJSON.number(o, "lat", "latitude"),
                    lon: ChatRichBlockJSON.number(o, "lon", "lng", "longitude"),
                    kind: Kind(rawValue: ChatRichBlockJSON.string(o, "kind", "type")?.lowercased() ?? "") ?? .other,
                    confirmation: ActJSON.text(o, "confirmation"),
                    note: ChatRichBlockJSON.string(o, "note")
                )
            }
            guard !items.isEmpty else { return nil }
            return Day(number: position + 1, date: ChatRichBlockJSON.string(raw, "date"), label: ChatRichBlockJSON.string(raw, "label", "title"), items: items)
        }
        guard !days.isEmpty else {
            return .failure(ChatVisualizationError("None of this itinerary block's days has an item with a title."))
        }
        return .success(ChatItinerarySpec(title: ChatRichBlockJSON.string(obj, "title"), days: days))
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
