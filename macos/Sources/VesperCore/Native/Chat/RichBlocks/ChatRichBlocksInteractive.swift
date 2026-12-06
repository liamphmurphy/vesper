import Foundation

// MARK: - Interactive and everyday rich blocks
//
// ask, quiz and workout live here; week, recipe and itinerary in the `+Plans` file beside it. All
// the logic the cards need (answer replies, set expansion, timers, week layout, scaling) is here so
// it can be tested without a view.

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

/// Loose readers for values personas write either as a string or a number.
enum ActJSON {
    /// A trimmed string, or a number written as text ("10" for 10).
    static func text(_ obj: [String: JSONValue], _ keys: String...) -> String? {
        for key in keys {
            switch obj[key] {
            case .string(let s):
                let t = s.trimmingCharacters(in: .whitespacesAndNewlines)
                if !t.isEmpty { return t }
            case .int(let n): return String(n)
            case .double(let d): return ActNumber.format(d)
            default: continue
            }
        }
        return nil
    }

    /// Strings from an array whose entries are strings or objects with a label or value.
    static func labels(_ obj: [String: JSONValue], _ key: String) -> [String] {
        guard let arr = obj[key]?.arrayVal else { return [] }
        var seen = Set<String>()
        return arr.compactMap { entry -> String? in
            switch entry {
            case .string, .int, .double: return text(["v": entry], "v")
            case .object(let o): return text(o, "label", "value", "title")
            default: return nil
            }
        }
        .filter { seen.insert($0).inserted }
    }
}

// MARK: - ask

/// Several questions answered together and sent back as one reply.
public struct ChatAskSpec: ChatRichBlockSpec {
    public enum FieldType: String, Sendable, Hashable, CaseIterable {
        case single, multi, text, longtext, number, slider, date, toggle
    }

    /// One field's value. Single and multi picks are both `choices`; a number being typed is
    /// `text` until it parses; a date is yyyy-MM-dd.
    public enum Answer: Sendable, Hashable {
        case text(String)
        case choices([String])
        case number(Double)
        case date(String)
        case toggle(Bool)
    }

    public struct Field: Sendable, Hashable, Identifiable {
        public var id: String
        public var label: String
        public var type: FieldType
        public var options: [String]
        public var defaultAnswer: Answer?
        public var placeholder: String?
        public var help: String?
        public var required: Bool
        public var min: Double?
        public var max: Double?
        public var step: Double?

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

    public var title: String?
    public var fields: [Field]

    public init(title: String? = nil, fields: [Field]) {
        self.title = title
        self.fields = fields
    }

    // MARK: Parsing

    public static func parse(_ code: String) -> Result<ChatAskSpec, ChatVisualizationError> {
        let obj: [String: JSONValue]
        switch ChatRichBlockJSON.object(code, kind: .ask) {
        case .success(let o): obj = o
        case .failure(let e): return .failure(e)
        }
        let raws = ChatRichBlockJSON.objects(obj, "fields", "questions")
        guard !raws.isEmpty else {
            return .failure(ChatVisualizationError("An ask block needs a fields list."))
        }
        var seen = Set<String>()
        var fields: [Field] = []
        for raw in raws {
            guard let id = ChatRichBlockJSON.string(raw, "id", "name"), !seen.contains(id) else { continue }
            let type = FieldType(rawValue: ChatRichBlockJSON.string(raw, "type")?.lowercased() ?? "") ?? .text
            let options = ActJSON.labels(raw, "options")
            if (type == .single || type == .multi) && options.isEmpty { continue }
            seen.insert(id)
            var field = Field(
                id: id,
                label: ChatRichBlockJSON.string(raw, "label", "question") ?? id,
                type: type,
                options: options,
                defaultAnswer: nil,
                placeholder: ChatRichBlockJSON.string(raw, "placeholder"),
                help: ChatRichBlockJSON.string(raw, "help"),
                required: ChatRichBlockJSON.bool(raw, "required") ?? false,
                min: ChatRichBlockJSON.number(raw, "min"),
                max: ChatRichBlockJSON.number(raw, "max"),
                step: ChatRichBlockJSON.number(raw, "step")
            )
            field.defaultAnswer = raw["default"].flatMap { defaultAnswer($0, for: field) }
            fields.append(field)
        }
        guard !fields.isEmpty else {
            return .failure(ChatVisualizationError("None of this ask block's fields can be shown: each needs an id, a label and a type (single and multi need options)."))
        }
        return .success(ChatAskSpec(title: ChatRichBlockJSON.string(obj, "title"), fields: fields))
    }

    /// A field's `default`, kept only when it fits the field's type and options.
    private static func defaultAnswer(_ value: JSONValue, for field: Field) -> Answer? {
        func option(_ v: JSONValue) -> String? {
            guard let s = ActJSON.text(["v": v], "v") else { return nil }
            return field.options.first { $0.caseInsensitiveCompare(s) == .orderedSame }
        }
        switch field.type {
        case .single:
            return option(value).map { .choices([$0]) }
        case .multi:
            let picks = (value.arrayVal ?? [value]).compactMap(option)
            return picks.isEmpty ? nil : .choices(field.options.filter(picks.contains))
        case .text, .longtext:
            return ActJSON.text(["v": value], "v").map(Answer.text)
        case .number:
            return ChatRichBlockJSON.number(["v": value], "v").map(Answer.number)
        case .slider:
            guard let n = ChatRichBlockJSON.number(["v": value], "v") else { return nil }
            let range = field.sliderRange
            return .number(Swift.min(range.upperBound, Swift.max(range.lowerBound, n)))
        case .date:
            guard let s = value.trimmedString,
                  ActDay.date(s, calendar: ActDay.gregorian(TimeZone(secondsFromGMT: 0)!)) != nil
            else { return nil }
            return .date(s)
        case .toggle:
            if let b = value.boolVal { return .toggle(b) }
            switch value.trimmedString?.lowercased() {
            case "yes", "true", "on": return .toggle(true)
            case "no", "false", "off": return .toggle(false)
            default: return nil
            }
        }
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

    // MARK: Keyboard navigation

    /// Field IDs that support direct keyboard option picking (`1`–`9` or Space toggle).
    public var keyboardSelectableFieldIds: [String] {
        fields.compactMap { field in
            switch field.type {
            case .single, .multi:
                return field.options.isEmpty ? nil : field.id
            case .toggle:
                return field.id
            case .text, .longtext, .number, .slider, .date:
                return nil
            }
        }
    }

    /// Resolves the active keyboard-selectable field ID, defaulting to the first unanswered
    /// required selectable field, then the first selectable field.
    public func resolveActiveFieldId(_ current: String?, answers: [String: Answer] = [:]) -> String? {
        let ids = keyboardSelectableFieldIds
        if let current, ids.contains(current) { return current }
        if let firstMissingRequired = fields.first(where: { ids.contains($0.id) && $0.required && !Self.isAnswered(answers[$0.id]) }) {
            return firstMissingRequired.id
        }
        return ids.first
    }

    /// Steps the active keyboard-selectable field ID up (`delta < 0`) or down (`delta > 0`).
    public func stepActiveFieldId(from current: String?, delta: Int, answers: [String: Answer] = [:]) -> String? {
        let ids = keyboardSelectableFieldIds
        guard !ids.isEmpty, delta != 0 else { return nil }
        guard let resolved = resolveActiveFieldId(current, answers: answers),
              let idx = ids.firstIndex(of: resolved) else {
            return ids.first
        }
        let next = max(0, min(ids.count - 1, idx + (delta > 0 ? 1 : -1)))
        return ids[next]
    }

    /// Applies a 1-based digit key (`"1"`...`"9"`) to a `.single` or `.multi` field, returning the
    /// next `Answer`, or `nil` if the key does not map to an option on `field`.
    public static func applyingDigitKey(_ key: String, to field: Field, current: Answer?) -> Answer? {
        let trimmed = key.trimmingCharacters(in: .whitespacesAndNewlines)
        guard trimmed.count == 1,
              let digit = Int(trimmed),
              digit >= 1,
              digit <= min(9, field.options.count) else {
            return nil
        }
        let option = field.options[digit - 1]
        let picks: [String] = if case .choices(let c)? = current { c } else { [] }
        switch field.type {
        case .single:
            return .choices(picks.contains(option) ? [] : [option])
        case .multi:
            let on = picks.contains(option)
            let next = on
                ? picks.filter { $0 != option }
                : field.options.filter { picks.contains($0) || $0 == option }
            return .choices(next)
        case .text, .longtext, .number, .slider, .date, .toggle:
            return nil
        }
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

extension ChatAskSpec.Answer {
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
        if case .string(let s)? = obj["text"] { self = .text(s) }
        else if let arr = obj["choices"]?.arrayVal { self = .choices(arr.compactMap(\.stringValue)) }
        else if let n = ChatRichBlockJSON.number(obj, "number") { self = .number(n) }
        else if case .string(let s)? = obj["date"] { self = .date(s) }
        else if case .bool(let b)? = obj["toggle"] { self = .toggle(b) }
        else { return nil }
    }
}

// MARK: - quiz

/// Flashcards rated again/hard/good/easy, logged to FSRS when a card has an id.
public struct ChatQuizSpec: ChatRichBlockSpec {
    public struct Card: Sendable, Hashable {
        public var front: String
        public var back: String
        /// The retention card this one reviews; nil for a card that isn't saved yet.
        public var cardId: String?

        public init(front: String, back: String, cardId: String? = nil) {
            self.front = front
            self.back = back
            self.cardId = cardId
        }
    }

    public var title: String?
    public var deck: String?
    public var cards: [Card]

    public init(title: String? = nil, deck: String? = nil, cards: [Card]) {
        self.title = title
        self.deck = deck
        self.cards = cards
    }

    public static func parse(_ code: String) -> Result<ChatQuizSpec, ChatVisualizationError> {
        let obj: [String: JSONValue]
        switch ChatRichBlockJSON.object(code, kind: .quiz) {
        case .success(let o): obj = o
        case .failure(let e): return .failure(e)
        }
        let raws = ChatRichBlockJSON.objects(obj, "cards")
        guard !raws.isEmpty else {
            return .failure(ChatVisualizationError("A quiz block needs a cards list."))
        }
        let cards = raws.compactMap { raw -> Card? in
            guard let front = ChatRichBlockJSON.string(raw, "front", "question"),
                  let back = ChatRichBlockJSON.string(raw, "back", "answer")
            else { return nil }
            return Card(front: front, back: back, cardId: ChatRichBlockJSON.string(raw, "cardId", "card_id"))
        }
        guard !cards.isEmpty else {
            return .failure(ChatVisualizationError("None of this quiz block's cards has both a front and a back."))
        }
        return .success(ChatQuizSpec(
            title: ChatRichBlockJSON.string(obj, "title"),
            deck: ChatRichBlockJSON.string(obj, "deck"),
            cards: cards
        ))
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
public struct ChatWorkoutSpec: ChatRichBlockSpec {
    public struct SetRow: Sendable, Hashable {
        public var reps: String?
        public var weight: String?

        public init(reps: String? = nil, weight: String? = nil) {
            self.reps = reps
            self.weight = weight
        }
    }

    public struct Exercise: Sendable, Hashable {
        public var name: String
        /// One row per set: a count expands to that many copies of the exercise's reps and weight.
        public var sets: [SetRow]
        public var reps: String?
        public var weight: String?
        public var restSeconds: Int?
        public var note: String?

        /// Whether every set is the same, so the header reads "4 × 6–8 @ 135 lb".
        public var isUniform: Bool { Set(sets).count <= 1 }
    }

    /// Rest when neither the exercise nor the block sets one.
    public static let defaultRestSeconds = 90
    static let maxSets = 30

    public var title: String?
    public var restSeconds: Int?
    public var exercises: [Exercise]

    public static func parse(_ code: String) -> Result<ChatWorkoutSpec, ChatVisualizationError> {
        let obj: [String: JSONValue]
        switch ChatRichBlockJSON.object(code, kind: .workout) {
        case .success(let o): obj = o
        case .failure(let e): return .failure(e)
        }
        let raws = ChatRichBlockJSON.objects(obj, "exercises")
        guard !raws.isEmpty else {
            return .failure(ChatVisualizationError("A workout block needs an exercises list."))
        }
        let exercises = raws.compactMap(exercise)
        guard !exercises.isEmpty else {
            return .failure(ChatVisualizationError("None of this workout block's exercises has a name."))
        }
        return .success(ChatWorkoutSpec(
            title: ChatRichBlockJSON.string(obj, "title"),
            restSeconds: ChatRichBlockJSON.int(obj, "restSeconds", "rest").map { max(0, $0) },
            exercises: exercises
        ))
    }

    private static func exercise(_ raw: [String: JSONValue]) -> Exercise? {
        guard let name = ChatRichBlockJSON.string(raw, "name") else { return nil }
        let reps = ActJSON.text(raw, "reps").map(dashed)
        let weight = ActJSON.text(raw, "weight")
        var rows: [SetRow] = []
        if let list = raw["sets"]?.arrayVal {
            for entry in list.prefix(maxSets) {
                if let o = entry.objectVal {
                    rows.append(SetRow(reps: ActJSON.text(o, "reps").map(dashed) ?? reps, weight: ActJSON.text(o, "weight") ?? weight))
                } else if let r = ActJSON.text(["v": entry], "v") {
                    rows.append(SetRow(reps: dashed(r), weight: weight))
                }
            }
        }
        if rows.isEmpty {
            let count = min(maxSets, max(1, ChatRichBlockJSON.int(raw, "sets") ?? 1))
            rows = Array(repeating: SetRow(reps: reps, weight: weight), count: count)
        }
        return Exercise(
            name: name,
            sets: rows,
            reps: reps,
            weight: weight,
            restSeconds: ChatRichBlockJSON.int(raw, "restSeconds", "rest").map { max(0, $0) },
            note: ChatRichBlockJSON.string(raw, "note")
        )
    }

    /// "6-8" as "6–8": a hyphen between numbers reads as a range.
    static func dashed(_ reps: String) -> String {
        reps.replacingOccurrences(of: #"(\d)\s*-\s*(\d)"#, with: "$1–$2", options: .regularExpression)
    }

    // MARK: Derived

    /// The rest after a set of exercise `index`: its own, else the block's, else 90 seconds.
    public func rest(forExercise index: Int) -> Int {
        guard exercises.indices.contains(index) else { return restSeconds ?? Self.defaultRestSeconds }
        return exercises[index].restSeconds ?? restSeconds ?? Self.defaultRestSeconds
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
