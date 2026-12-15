import Foundation
import VesperClient

// MARK: - Interactive and everyday rich blocks
//
// ask, quiz and workout live here; week, recipe and itinerary in the `+Plans` file beside it. The
// Rust core parses each fence body and derives what the cards show from it
// (`rust/crates/client/vesper-client-rich-blocks/src/interactive`); what stays here needs the
// calendar, the time zone database or the card's session state.

// MARK: - Shared helpers

/// Countdown math for rest and step timers. A timer is stored as its end date, not a ticking
/// counter, so it stays right however often its row is rebuilt.
public enum ActClock {
    /// Seconds left until `end`, never negative.
    public static func remaining(until end: Date, now: Date) -> TimeInterval {
        max(0, end.timeIntervalSince(now))
    }

    /// How much of a `duration`-second timer ending at `end` has run, 0 to 1.
    public static func progress(until end: Date, duration: TimeInterval, now: Date) -> Double {
        guard duration > 0 else { return 1 }
        return min(1, max(0, 1 - remaining(until: end, now: now) / duration))
    }
}

/// Calendar days written as yyyy-MM-dd.
enum ActDay {
    static let posix = Locale(identifier: "en_US_POSIX")

    /// Midnight of a yyyy-MM-dd day in `calendar`'s time zone; nil for anything else.
    static func date(_ text: String, calendar: Calendar) -> Date? {
        let parts = text.trimmingCharacters(in: .whitespaces).split(separator: "-")
        guard parts.count == 3, parts[0].count == 4,
              let y = Int(parts[0]), let m = Int(parts[1]), let d = Int(parts[2]),
              (1...12).contains(m), (1...31).contains(d)
        else { return nil }
        let comps = DateComponents(year: y, month: m, day: d)
        guard let date = calendar.date(from: comps),
              calendar.component(.day, from: date) == d
        else { return nil }
        return date
    }

    /// `date` as yyyy-MM-dd in `calendar`'s time zone.
    static func string(_ date: Date, calendar: Calendar) -> String {
        let c = calendar.dateComponents([.year, .month, .day], from: date)
        return String(format: "%04d-%02d-%02d", c.year ?? 0, c.month ?? 0, c.day ?? 0)
    }

    static func gregorian(_ timeZone: TimeZone) -> Calendar {
        var calendar = Calendar(identifier: .gregorian)
        calendar.timeZone = timeZone
        calendar.locale = posix
        return calendar
    }

    /// `date` formatted with a fixed English pattern in `timeZone`.
    static func format(_ date: Date, _ pattern: String, timeZone: TimeZone) -> String {
        let formatter = DateFormatter()
        formatter.locale = posix
        formatter.timeZone = timeZone
        formatter.dateFormat = pattern
        return formatter.string(from: date)
    }
}

// MARK: - ask

/// Several questions answered together and sent back as one reply.
public typealias ChatAskSpec = RbAsk

extension RbAskField: Identifiable {}

extension RbAsk {
    public typealias Answer = RbAskAnswer
    public typealias Field = RbAskField

    // MARK: Dates

    /// A date picker's value as yyyy-MM-dd in the person's calendar.
    public static func dateString(from date: Date, calendar: Calendar = .current) -> String {
        ActDay.string(date, calendar: calendar)
    }

    /// A yyyy-MM-dd answer as a date for the picker.
    public static func date(from string: String, calendar: Calendar = .current) -> Date? {
        ActDay.date(string, calendar: calendar)
    }
}

extension RbAskAnswer {
    public static func text(_ value: String) -> Self { .text(value: value) }
    public static func choices(_ values: [String]) -> Self { .choices(values: values) }
    public static func number(_ value: Double) -> Self { .number(value: value) }
    public static func date(_ value: String) -> Self { .date(value: value) }
    public static func toggle(_ value: Bool) -> Self { .toggle(value: value) }

    /// The answer as kept in the card's session state, so a draft survives its row being rebuilt.
    public var json: JSONValue {
        switch self {
        case .text(let s): .object(["text": .string(s)])
        case .choices(let picks): .object(["choices": .array(picks.map(JSONValue.string))])
        case .number(let n): .object(["number": .double(n)])
        case .date(let s): .object(["date": .string(s)])
        case .toggle(let b): .object(["toggle": .bool(b)])
        }
    }

    public init?(json: JSONValue) {
        guard let obj = json.objectVal else { return nil }
        if case .string(let s)? = obj["text"] { self = .text(value: s) }
        else if let arr = obj["choices"]?.arrayVal { self = .choices(values: arr.compactMap(\.stringValue)) }
        else if let n = obj["number"].flatMap(Self.number) { self = .number(value: n) }
        else if case .string(let s)? = obj["date"] { self = .date(value: s) }
        else if case .bool(let b)? = obj["toggle"] { self = .toggle(value: b) }
        else { return nil }
    }

    /// A number kept as an int, a double or a numeric string.
    private static func number(_ value: JSONValue) -> Double? {
        switch value {
        case .int(let n): Double(n)
        case .double(let d): d
        case .string(let s): Double(s.trimmingCharacters(in: .whitespaces))
        default: nil
        }
    }
}

// MARK: - quiz

/// Flashcards rated again/hard/good/easy, logged to FSRS when a card has an id.
public typealias ChatQuizSpec = RbQuiz

extension RbQuiz {
    public typealias Card = RbQuizCard

    /// How many of each rating, in the rating order, for the end-of-deck summary.
    public static func tally(_ ratings: some Sequence<RetentionRating>) -> [(rating: RetentionRating, count: Int)] {
        var counts: [RetentionRating: Int] = [:]
        for r in ratings { counts[r, default: 0] += 1 }
        return RetentionRating.allCases.map { ($0, counts[$0] ?? 0) }
    }
}

// MARK: - workout

/// Exercises expanded into sets to tick off, each tick starting a rest timer.
public typealias ChatWorkoutSpec = RbWorkout

extension RbWorkout {
    public typealias SetRow = RbWorkoutSet
    public typealias Exercise = RbWorkoutExercise
}
