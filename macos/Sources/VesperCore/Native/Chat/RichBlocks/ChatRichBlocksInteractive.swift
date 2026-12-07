import Foundation
import VesperClient

// MARK: - Interactive and everyday rich blocks
//
// ask, quiz and workout live here; week, recipe and itinerary in the `+Plans` file beside it. The
// Rust core parses each fence body (`rust/vesper-client/src/rich_blocks/interactive`); the logic
// the cards need on top (answer replies, timers, week layout, scaling) is here so it can be tested
// without a view.

// MARK: - Shared helpers

/// Number formatting the cards share: short, with no trailing zeros.
public enum ActNumber {
    /// `value` with up to `decimals` decimals and trailing zeros dropped ("2", "1.5", "0.25").
    public static func format(_ value: Double, decimals: Int = 2) -> String {
        guard value.isFinite else { return "0" }
        var text = String(format: "%.\(max(0, decimals))f", value)
        if text.contains(".") {
            while text.hasSuffix("0") { text.removeLast() }
            if text.hasSuffix(".") { text.removeLast() }
        }
        return text == "-0" ? "0" : text
    }
}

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

    /// "m:ss", rounding up so a running timer never reads 0:00.
    public static func format(seconds: TimeInterval) -> String {
        let total = max(0, Int(seconds.rounded(.up)))
        return String(format: "%d:%02d", total / 60, total % 60)
    }

    /// A duration in minutes as "25 min" or "1 h 5 min".
    public static func minutesLabel(_ minutes: Int) -> String {
        guard minutes >= 60 else { return "\(max(0, minutes)) min" }
        let rest = minutes % 60
        return rest == 0 ? "\(minutes / 60) h" : "\(minutes / 60) h \(rest) min"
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

extension RbAskFieldKind: CaseIterable {
    public static let allCases: [RbAskFieldKind] = [
        .single, .multi, .text, .longtext, .number, .slider, .date, .toggle,
    ]
}

extension RbAskField: Identifiable {
    public var type: RbAskFieldKind { kind }

    /// The slider's range: the block's bounds, else 0–100.
    public var sliderRange: ClosedRange<Double> {
        let lo = min ?? 0
        let hi = max ?? Swift.max(lo + 1, 100)
        return hi > lo ? lo...hi : lo...(lo + 1)
    }

    /// The slider's step, 1 unless the block gives a positive one.
    public var sliderStep: Double {
        if let step, step > 0 { return step }
        return 1
    }
}

extension RbAsk: ChatRichBlockSpec {
    public typealias FieldType = RbAskFieldKind
    public typealias Answer = RbAskAnswer
    public typealias Field = RbAskField

    // MARK: Parsing

    public static func parse(_ code: String) -> Result<ChatAskSpec, ChatVisualizationError> {
        RustRichBlock.parse { try parseRbAsk(source: code) }
    }

    // MARK: Answers

    /// What a field holds before the person touches it: its default, a slider's low end, or off.
    public func initialAnswer(for field: Field) -> Answer? {
        if let answer = field.defaultAnswer { return answer }
        switch field.type {
        case .slider: return .number(field.sliderRange.lowerBound)
        case .toggle: return .toggle(false)
        default: return nil
        }
    }

    /// The answers to send: the person's drafts over each field's initial value.
    public func effectiveAnswers(drafts: [String: Answer]) -> [String: Answer] {
        var out: [String: Answer] = [:]
        for field in fields {
            guard var answer = drafts[field.id] ?? initialAnswer(for: field) else { continue }
            if field.type == .number, case .text(let typed) = answer, let n = Self.number(typed) {
                answer = .number(n)
            }
            out[field.id] = answer
        }
        return out
    }

    /// Whether `answer` counts as answered for its field.
    public static func isAnswered(_ answer: Answer?) -> Bool {
        switch answer {
        case nil: false
        case .text(let s), .date(let s): !s.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
        case .choices(let picks): !picks.isEmpty
        case .number, .toggle: true
        }
    }

    /// Why `answer` can't be sent for `field`, nil when it can.
    public static func problem(for field: Field, answer: Answer?) -> String? {
        guard isAnswered(answer) else { return field.required ? "Required" : nil }
        guard field.type == .number else { return nil }
        let value: Double?
        switch answer {
        case .number(let n): value = n
        case .text(let s): value = number(s)
        default: value = nil
        }
        guard let value, value.isFinite else { return "Enter a number" }
        if let lo = field.min, value < lo { return "At least \(ActNumber.format(lo))" }
        if let hi = field.max, value > hi { return "At most \(ActNumber.format(hi))" }
        return nil
    }

    /// A typed number, allowing thousands separators.
    static func number(_ typed: String) -> Double? {
        Double(typed.trimmingCharacters(in: .whitespaces).replacingOccurrences(of: ",", with: ""))
    }

    /// Whether every field's answer can be sent.
    public func canSend(_ answers: [String: Answer]) -> Bool {
        fields.allSatisfy { Self.problem(for: $0, answer: answers[$0.id]) == nil }
    }

    /// The labels of required fields still empty.
    public func missingRequired(_ answers: [String: Answer]) -> [String] {
        fields.filter { $0.required && !Self.isAnswered(answers[$0.id]) }.map(\.label)
    }

    /// An answer as written in the reply: picks joined with ", ", numbers without trailing zeros,
    /// dates yyyy-MM-dd, toggles Yes/No, and "—" for anything unanswered.
    public static func displayValue(_ answer: Answer?) -> String {
        guard isAnswered(answer), let answer else { return "—" }
        switch answer {
        case .text(let s): return s.trimmingCharacters(in: .whitespacesAndNewlines)
        case .choices(let picks): return picks.joined(separator: ", ")
        case .number(let n): return ActNumber.format(n, decimals: 6)
        case .date(let s): return s
        case .toggle(let b): return b ? "Yes" : "No"
        }
    }

    /// The label as it appears between the reply's bold markers: no asterisks or line breaks.
    static func replyLabel(_ label: String) -> String {
        label
            .replacingOccurrences(of: "*", with: "")
            .components(separatedBy: .newlines)
            .joined(separator: " ")
            .trimmingCharacters(in: .whitespaces)
    }

    /// The whole form as one reply: a `**Label:** value` line per field, in order, which
    /// `submittedAnswers(nextMessageBody:)` reads back.
    public func replyMessage(answers: [String: Answer]) -> String {
        fields
            .map { "**\(Self.replyLabel($0.label)):** \(Self.displayValue(answers[$0.id]))" }
            .joined(separator: "\n")
    }

    /// The submitted values by field id when `nextMessageBody` is this form's reply, else nil.
    /// Every field's marker must appear in order, the first at the start of a line; a value runs
    /// to the next marker, so a long answer may span lines.
    public func submittedAnswers(nextMessageBody: String?) -> [String: String]? {
        guard let raw = nextMessageBody, !raw.isEmpty else { return nil }
        let body = raw.replacingOccurrences(of: "\r\n", with: "\n")
        var markers: [(id: String, range: Range<String.Index>)] = []
        var cursor = body.startIndex
        for field in fields {
            let marker = "**\(Self.replyLabel(field.label)):**"
            guard let range = body.range(of: marker, range: cursor..<body.endIndex) else { return nil }
            markers.append((field.id, range))
            cursor = range.upperBound
        }
        guard let first = markers.first?.range.lowerBound,
              first == body.startIndex || body[body.index(before: first)] == "\n"
        else { return nil }
        var out: [String: String] = [:]
        for (i, marker) in markers.enumerated() {
            let end = i + 1 < markers.count ? markers[i + 1].range.lowerBound : body.endIndex
            out[marker.id] = body[marker.range.upperBound..<end].trimmingCharacters(in: .whitespacesAndNewlines)
        }
        return out
    }

    // MARK: Dates

    /// A date picker's value as yyyy-MM-dd in the person's calendar.
    public static func dateString(from date: Date, calendar: Calendar = .current) -> String {
        ActDay.string(date, calendar: calendar)
    }

    /// A yyyy-MM-dd answer as a date for the picker.
    public static func date(from string: String, calendar: Calendar = .current) -> Date? {
        ActDay.date(string, calendar: calendar)
    }

    // MARK: Fallback

    public var markdownFallback: String {
        var lines: [String] = []
        for (i, field) in fields.enumerated() {
            var line = "\(i + 1). **\(Self.replyLabel(field.label))**"
            if field.required { line += " (required)" }
            switch field.type {
            case .single: line += ": pick one of \(field.options.joined(separator: ", "))"
            case .multi: line += ": pick any of \(field.options.joined(separator: ", "))"
            case .slider:
                let r = field.sliderRange
                line += ": \(ActNumber.format(r.lowerBound))–\(ActNumber.format(r.upperBound))"
            case .number: line += ": a number"
            case .date: line += ": a date"
            case .toggle: line += ": yes or no"
            case .text, .longtext: break
            }
            if let d = field.defaultAnswer { line += " (default: \(Self.displayValue(d)))" }
            lines.append(line)
            if let help = field.help { lines.append("   \(help)") }
        }
        return lines.joined(separator: "\n")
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
        else if let n = ChatRichBlockJSON.number(obj, "number") { self = .number(value: n) }
        else if case .string(let s)? = obj["date"] { self = .date(value: s) }
        else if case .bool(let b)? = obj["toggle"] { self = .toggle(value: b) }
        else { return nil }
    }
}

// MARK: - quiz

/// Flashcards rated again/hard/good/easy, logged to FSRS when a card has an id.
public typealias ChatQuizSpec = RbQuiz

extension RbQuiz: ChatRichBlockSpec {
    public typealias Card = RbQuizCard

    public static func parse(_ code: String) -> Result<ChatQuizSpec, ChatVisualizationError> {
        RustRichBlock.parse { try parseRbQuiz(source: code) }
    }

    /// The deck unsaved cards are added to.
    public var deckName: String { deck ?? "General" }

    /// The cards with no retention id, which the card offers to save.
    public var unsavedCards: [Card] { cards.filter { $0.cardId == nil } }

    /// How many of each rating, in the rating order, for the end-of-deck summary.
    public static func tally(_ ratings: some Sequence<RetentionRating>) -> [(rating: RetentionRating, count: Int)] {
        var counts: [RetentionRating: Int] = [:]
        for r in ratings { counts[r, default: 0] += 1 }
        return RetentionRating.allCases.map { ($0, counts[$0] ?? 0) }
    }

    /// The progress label for a zero-based position: "3 / 10".
    public func progressLabel(index: Int) -> String {
        "\(min(cards.count, index + 1)) / \(cards.count)"
    }

    public var markdownFallback: String {
        cards.enumerated().map { i, card in
            "**\(i + 1). \(card.front)**\n\n\(card.back)"
        }
        .joined(separator: "\n\n---\n\n")
    }
}

// MARK: - workout

/// Exercises expanded into sets to tick off, each tick starting a rest timer.
public typealias ChatWorkoutSpec = RbWorkout

extension RbWorkoutExercise {
    /// Whether every set is the same, so the header reads "4 × 6–8 @ 135 lb".
    public var isUniform: Bool { Set(sets).count <= 1 }
}

extension RbWorkout: ChatRichBlockSpec {
    public typealias SetRow = RbWorkoutSet
    public typealias Exercise = RbWorkoutExercise

    /// Rest when neither the exercise nor the block sets one.
    public static let defaultRestSeconds = 90

    public static func parse(_ code: String) -> Result<ChatWorkoutSpec, ChatVisualizationError> {
        RustRichBlock.parse { try parseRbWorkout(source: code) }
    }

    // MARK: Derived

    /// The rest after a set of exercise `index`: its own, else the block's, else 90 seconds.
    public func rest(forExercise index: Int) -> Int {
        guard exercises.indices.contains(index) else { return restSeconds.map(Int.init) ?? Self.defaultRestSeconds }
        return exercises[index].restSeconds.map(Int.init) ?? restSeconds.map(Int.init) ?? Self.defaultRestSeconds
    }

    public var totalSets: Int { exercises.reduce(0) { $0 + $1.sets.count } }

    /// The stable key a ticked set is stored under.
    public static func setID(exercise: Int, set: Int) -> String { "\(exercise).\(set)" }

    /// Every set's key, in order.
    public var allSetIDs: [String] {
        exercises.enumerated().flatMap { ei, ex in ex.sets.indices.map { Self.setID(exercise: ei, set: $0) } }
    }

    /// The exercise's prescription: "4 × 6–8 @ 135 lb", "3 × AMRAP", or each set listed when they differ.
    public static func summary(of exercise: Exercise) -> String {
        if exercise.isUniform, let row = exercise.sets.first {
            var text = row.reps.map { "\(exercise.sets.count) × \($0)" }
                ?? "\(exercise.sets.count) \(exercise.sets.count == 1 ? "set" : "sets")"
            if let w = row.weight { text += " @ \(w)" }
            return text
        }
        return exercise.sets.map(rowLabel).joined(separator: " · ")
    }

    /// One set as "10 @ 55 lb".
    static func rowLabel(_ row: SetRow) -> String {
        switch (row.reps, row.weight) {
        case let (r?, w?): "\(r) @ \(w)"
        case let (r?, nil): r
        case let (nil, w?): w
        case (nil, nil): "1 set"
        }
    }

    /// A set chip's label: the reps (or "Set 2") when sets match, the reps and weight when they differ.
    public static func chipLabel(of exercise: Exercise, set index: Int) -> String {
        guard exercise.sets.indices.contains(index) else { return "Set \(index + 1)" }
        if exercise.isUniform { return exercise.sets[index].reps ?? "Set \(index + 1)" }
        return rowLabel(exercise.sets[index])
    }

    public var markdownFallback: String {
        var lines: [String] = []
        for (i, ex) in exercises.enumerated() {
            lines.append("\(i + 1). **\(ex.name)**: \(Self.summary(of: ex)), rest \(ActClock.format(seconds: TimeInterval(rest(forExercise: i))))")
            if let note = ex.note { lines.append("   _\(note)_") }
        }
        return lines.joined(separator: "\n")
    }
}
