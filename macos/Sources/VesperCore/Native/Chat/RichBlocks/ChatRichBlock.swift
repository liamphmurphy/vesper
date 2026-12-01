import Foundation

// MARK: - Rich reply blocks

/// What every rich block's spec provides. A spec parses its fence body, names itself for the card
/// header and the outline, and renders as plain markdown where a platform has no native card yet
/// (the iOS companion today) or the block is exported as text.
public protocol ChatRichBlockSpec: Sendable, Equatable, Hashable {
    /// The card's title, nil when the block didn't give one (the card falls back to the kind's name).
    var title: String? { get }
    /// The block as ordinary markdown: readable anywhere that can't draw the native card.
    var markdownFallback: String { get }
    static func parse(_ code: String) -> Result<Self, ChatVisualizationError>
}

/// The fence tags drawn as rich blocks. They share one transcript segment (`.richBlock`) so each
/// platform's exhaustive segment switch handles them in one place, and a new kind is added here,
/// in `ChatRichBlock`, and in its group's spec and view files.
public enum ChatRichBlockKind: String, Sendable, CaseIterable, Hashable {
    // Engineering
    case run
    case stacktrace
    case changeset
    case flame
    case logs
    case cron
    case codeTour = "code-tour"
    // Planning and design
    case estimate
    case decision
    case positions
    case palette
    case gauge
    case annotate
    // Interactive and everyday
    case ask
    case quiz
    case week
    case workout
    case recipe
    case itinerary
    // Tabletop and story
    case statblock
    case initiative
    case handout
    case scene

    /// The kind for a fence's info string, nil for any other fence. Only the first word counts and
    /// case doesn't, like every other chat fence.
    public static func classify(info: String?) -> ChatRichBlockKind? {
        ChatRichBlockKind(rawValue: ChatFenceParsers.firstWord(of: info))
    }

    /// Every fence tag, for the streaming and outline sets that key on the raw tag.
    public static var fenceTags: [String] { allCases.map(\.rawValue) }

    /// The card's fallback title and the outline's noun.
    public var displayName: String {
        switch self {
        case .run: "Command run"
        case .stacktrace: "Stack trace"
        case .changeset: "Changes"
        case .flame: "Flame graph"
        case .logs: "Logs"
        case .cron: "Schedule"
        case .codeTour: "Code tour"
        case .estimate: "Estimate"
        case .decision: "Decision"
        case .positions: "Positions"
        case .palette: "Palette"
        case .gauge: "Progress"
        case .annotate: "Annotated image"
        case .ask: "A few questions"
        case .quiz: "Quiz"
        case .week: "Week"
        case .workout: "Workout"
        case .recipe: "Recipe"
        case .itinerary: "Itinerary"
        case .statblock: "Stat block"
        case .initiative: "Initiative"
        case .handout: "Handout"
        case .scene: "Scene"
        }
    }

    /// SF Symbol for the card header and the outline row.
    public var symbol: String {
        switch self {
        case .run: "terminal"
        case .stacktrace: "exclamationmark.triangle"
        case .changeset: "doc.badge.plus"
        case .flame: "flame"
        case .logs: "text.alignleft"
        case .cron: "clock.arrow.circlepath"
        case .codeTour: "point.topleft.down.to.point.bottomright.curvepath"
        case .estimate: "gauge.with.dots.needle.33percent"
        case .decision: "checkmark.seal"
        case .positions: "person.3"
        case .palette: "paintpalette"
        case .gauge: "target"
        case .annotate: "mappin.and.ellipse"
        case .ask: "questionmark.bubble"
        case .quiz: "rectangle.on.rectangle.angled"
        case .week: "calendar"
        case .workout: "dumbbell"
        case .recipe: "fork.knife"
        case .itinerary: "airplane"
        case .statblock: "shield.lefthalf.filled"
        case .initiative: "list.number"
        case .handout: "scroll"
        case .scene: "theatermasks"
        }
    }

    /// Shown in place of the block while its fence is still streaming.
    public var placeholderLabel: String {
        switch self {
        case .run: "Formatting command output…"
        case .stacktrace: "Reading the stack trace…"
        case .changeset: "Listing changes…"
        case .flame: "Building flame graph…"
        case .logs: "Formatting logs…"
        case .cron: "Reading the schedule…"
        case .codeTour: "Preparing code tour…"
        case .estimate: "Building estimate…"
        case .decision: "Writing up the decision…"
        case .positions: "Lining up positions…"
        case .palette: "Mixing palette…"
        case .gauge: "Measuring progress…"
        case .annotate: "Annotating image…"
        case .ask: "Preparing questions…"
        case .quiz: "Shuffling flashcards…"
        case .week: "Laying out the week…"
        case .workout: "Planning workout…"
        case .recipe: "Writing recipe…"
        case .itinerary: "Planning itinerary…"
        case .statblock: "Writing stat block…"
        case .initiative: "Rolling initiative…"
        case .handout: "Inking the handout…"
        case .scene: "Setting the scene…"
        }
    }

    /// The live status line while a persona writes the block.
    public var status: ChatStatusInfo {
        switch self {
        case .run: ChatStatusInfo(kind: .tests, phrase: "formatting a command run")
        case .stacktrace: ChatStatusInfo(kind: .readingCode, phrase: "laying out a stack trace")
        case .changeset: ChatStatusInfo(kind: .writingCode, phrase: "listing changed files")
        case .flame: ChatStatusInfo(kind: .chart, phrase: "building a flame graph")
        case .logs: ChatStatusInfo(kind: .terminal, phrase: "formatting logs")
        case .cron: ChatStatusInfo(kind: .schedule, phrase: "reading a schedule")
        case .codeTour: ChatStatusInfo(kind: .readingCode, phrase: "preparing a code tour")
        case .estimate: ChatStatusInfo(kind: .chart, phrase: "estimating the work")
        case .decision: ChatStatusInfo(kind: .choices, phrase: "writing up a decision")
        case .positions: ChatStatusInfo(kind: .choices, phrase: "lining up positions")
        case .palette: ChatStatusInfo(kind: .design, phrase: "mixing a palette")
        case .gauge: ChatStatusInfo(kind: .chart, phrase: "measuring progress")
        case .annotate: ChatStatusInfo(kind: .imageView, phrase: "annotating an image")
        case .ask: ChatStatusInfo(kind: .choices, phrase: "preparing a few questions")
        case .quiz: ChatStatusInfo(kind: .learning, phrase: "preparing a quiz")
        case .week: ChatStatusInfo(kind: .schedule, phrase: "laying out the week")
        case .workout: ChatStatusInfo(kind: .schedule, phrase: "planning a workout")
        case .recipe: ChatStatusInfo(kind: .wiki, phrase: "writing a recipe")
        case .itinerary: ChatStatusInfo(kind: .web, phrase: "planning an itinerary")
        case .statblock: ChatStatusInfo(kind: .wiki, phrase: "writing a stat block")
        case .initiative: ChatStatusInfo(kind: .choices, phrase: "rolling initiative")
        case .handout: ChatStatusInfo(kind: .image, phrase: "preparing a handout")
        case .scene: ChatStatusInfo(kind: .writingReply, phrase: "setting the scene")
        }
    }
}

/// One parsed rich block. Specs live in the group files beside this one.
public enum ChatRichBlock: Sendable, Equatable, Hashable {
    case run(ChatRunSpec)
    case stacktrace(ChatStacktraceSpec)
    case changeset(ChatChangesetSpec)
    case flame(ChatFlameSpec)
    case logs(ChatLogsSpec)
    case cron(ChatCronSpec)
    case codeTour(ChatCodeTourSpec)
    case estimate(ChatEstimateSpec)
    case decision(ChatDecisionSpec)
    case positions(ChatPositionsSpec)
    case palette(ChatPaletteSpec)
    case gauge(ChatGaugeSpec)
    case annotate(ChatAnnotateSpec)
    case ask(ChatAskSpec)
    case quiz(ChatQuizSpec)
    case week(ChatWeekSpec)
    case workout(ChatWorkoutSpec)
    case recipe(ChatRecipeSpec)
    case itinerary(ChatItinerarySpec)
    case statblock(ChatStatblockSpec)
    case initiative(ChatInitiativeSpec)
    case handout(ChatHandoutSpec)
    case scene(ChatSceneSpec)

    public static func parse(kind: ChatRichBlockKind, source: String) -> Result<ChatRichBlock, ChatVisualizationError> {
        switch kind {
        case .run: ChatRunSpec.parse(source).map(ChatRichBlock.run)
        case .stacktrace: ChatStacktraceSpec.parse(source).map(ChatRichBlock.stacktrace)
        case .changeset: ChatChangesetSpec.parse(source).map(ChatRichBlock.changeset)
        case .flame: ChatFlameSpec.parse(source).map(ChatRichBlock.flame)
        case .logs: ChatLogsSpec.parse(source).map(ChatRichBlock.logs)
        case .cron: ChatCronSpec.parse(source).map(ChatRichBlock.cron)
        case .codeTour: ChatCodeTourSpec.parse(source).map(ChatRichBlock.codeTour)
        case .estimate: ChatEstimateSpec.parse(source).map(ChatRichBlock.estimate)
        case .decision: ChatDecisionSpec.parse(source).map(ChatRichBlock.decision)
        case .positions: ChatPositionsSpec.parse(source).map(ChatRichBlock.positions)
        case .palette: ChatPaletteSpec.parse(source).map(ChatRichBlock.palette)
        case .gauge: ChatGaugeSpec.parse(source).map(ChatRichBlock.gauge)
        case .annotate: ChatAnnotateSpec.parse(source).map(ChatRichBlock.annotate)
        case .ask: ChatAskSpec.parse(source).map(ChatRichBlock.ask)
        case .quiz: ChatQuizSpec.parse(source).map(ChatRichBlock.quiz)
        case .week: ChatWeekSpec.parse(source).map(ChatRichBlock.week)
        case .workout: ChatWorkoutSpec.parse(source).map(ChatRichBlock.workout)
        case .recipe: ChatRecipeSpec.parse(source).map(ChatRichBlock.recipe)
        case .itinerary: ChatItinerarySpec.parse(source).map(ChatRichBlock.itinerary)
        case .statblock: ChatStatblockSpec.parse(source).map(ChatRichBlock.statblock)
        case .initiative: ChatInitiativeSpec.parse(source).map(ChatRichBlock.initiative)
        case .handout: ChatHandoutSpec.parse(source).map(ChatRichBlock.handout)
        case .scene: ChatSceneSpec.parse(source).map(ChatRichBlock.scene)
        }
    }

    public var kind: ChatRichBlockKind {
        switch self {
        case .run: .run
        case .stacktrace: .stacktrace
        case .changeset: .changeset
        case .flame: .flame
        case .logs: .logs
        case .cron: .cron
        case .codeTour: .codeTour
        case .estimate: .estimate
        case .decision: .decision
        case .positions: .positions
        case .palette: .palette
        case .gauge: .gauge
        case .annotate: .annotate
        case .ask: .ask
        case .quiz: .quiz
        case .week: .week
        case .workout: .workout
        case .recipe: .recipe
        case .itinerary: .itinerary
        case .statblock: .statblock
        case .initiative: .initiative
        case .handout: .handout
        case .scene: .scene
        }
    }

    /// The parsed spec, for what every kind shares (title, markdown fallback).
    public var spec: any ChatRichBlockSpec {
        switch self {
        case .run(let s): s
        case .stacktrace(let s): s
        case .changeset(let s): s
        case .flame(let s): s
        case .logs(let s): s
        case .cron(let s): s
        case .codeTour(let s): s
        case .estimate(let s): s
        case .decision(let s): s
        case .positions(let s): s
        case .palette(let s): s
        case .gauge(let s): s
        case .annotate(let s): s
        case .ask(let s): s
        case .quiz(let s): s
        case .week(let s): s
        case .workout(let s): s
        case .recipe(let s): s
        case .itinerary(let s): s
        case .statblock(let s): s
        case .initiative(let s): s
        case .handout(let s): s
        case .scene(let s): s
        }
    }

    /// The header title: the block's own, else the kind's name.
    public var title: String {
        let own = spec.title?.trimmingCharacters(in: .whitespacesAndNewlines) ?? ""
        return own.isEmpty ? kind.displayName : own
    }

    public var markdownFallback: String { spec.markdownFallback }
}

// MARK: - Saving to Knowledge

/// Page paths for cards that save themselves to Knowledge (decision, statblock). It follows the
/// server's rules (artifacts.NoteSegment, ValidNotePath), so a title with `#` or `[` in it saves
/// instead of being refused.
public enum ChatRichBlockKnowledgePath {
    /// The server allows nine levels.
    static let maxSegments = 9

    /// One path segment: `[ ] # | ^`, slashes and control characters become spaces, whitespace
    /// collapses, a trailing ".md" goes, and a blank or dot-only name becomes `fallback`.
    public static func segment(_ raw: String, fallback: String = "Untitled") -> String {
        let unsafe = Set("[]#|^/\\".unicodeScalars)
        var scalars = String.UnicodeScalarView()
        for scalar in raw.unicodeScalars {
            scalars.append(unsafe.contains(scalar) || scalar.value < 32 ? " " : scalar)
        }
        var base = String(scalars).split(whereSeparator: \.isWhitespace).joined(separator: " ")
        while base.hasSuffix(".md") {
            base = String(base.dropLast(3)).trimmingCharacters(in: .whitespaces)
        }
        return base.isEmpty || base == "." || base == ".." ? fallback : base
    }

    /// Where a block saves: its own `path` when it gave one, where a trailing "/" names the folder
    /// the page goes in, else `defaultFolder/name`. Every segment is made safe.
    public static func path(explicit: String?, defaultFolder: String, name: String) -> String {
        let leaf = segment(name)
        let given = explicit?.trimmingCharacters(in: .whitespacesAndNewlines) ?? ""
        guard !given.isEmpty else { return "\(segment(defaultFolder))/\(leaf)" }
        var parts = given.split(separator: "/").map { segment(String($0)) }
        if given.hasSuffix("/") || parts.isEmpty { parts.append(leaf) }
        if parts.count > maxSegments {
            parts = Array(parts.prefix(maxSegments - 1)) + [parts[parts.count - 1]]
        }
        return parts.joined(separator: "/")
    }

    /// The path to try on the given attempt when the first is taken: "Decisions/Name 2", " 3"…
    public static func candidate(_ path: String, attempt: Int) -> String {
        attempt <= 1 ? path : "\(path) \(attempt)"
    }

    /// Whether a create failed only because a page already has that path, so the next candidate
    /// may work.
    public static func isPathTaken(_ error: Error) -> Bool {
        guard case APIError.http(let status, let message)? = error as? APIError else { return false }
        return (status == 400 || status == 409) && message.contains("already exists")
    }
}

// MARK: - Shared parsing helpers

/// JSON plumbing every rich block parser shares, so each reports the same errors.
public enum ChatRichBlockJSON {
    /// The fence body as a JSON object, or a failure naming the block.
    public static func object(_ code: String, kind: ChatRichBlockKind) -> Result<[String: JSONValue], ChatVisualizationError> {
        let trimmed = code.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty else {
            return .failure(ChatVisualizationError("This \(kind.rawValue) block is empty."))
        }
        guard let data = trimmed.data(using: .utf8),
              let root = try? JSONDecoder().decode(JSONValue.self, from: data)
        else {
            return .failure(ChatVisualizationError("This \(kind.rawValue) block isn't valid JSON."))
        }
        guard case .object(let obj) = root else {
            return .failure(ChatVisualizationError("A \(kind.rawValue) block must be a JSON object."))
        }
        return .success(obj)
    }

    /// Whether the fence body looks like JSON, for kinds that also accept raw text.
    public static func looksLikeJSON(_ code: String) -> Bool {
        code.trimmingCharacters(in: .whitespacesAndNewlines).hasPrefix("{")
    }

    /// A string field, trimmed; nil when missing or blank.
    public static func string(_ obj: [String: JSONValue], _ keys: String...) -> String? {
        for key in keys {
            if let s = obj[key]?.trimmedString, !s.isEmpty { return s }
        }
        return nil
    }

    /// A number field from an int, double or numeric string.
    public static func number(_ obj: [String: JSONValue], _ keys: String...) -> Double? {
        for key in keys {
            guard let value = obj[key] else { continue }
            switch value {
            case .int(let n): return Double(n)
            case .double(let d): return d
            case .string(let s): if let d = Double(s.trimmingCharacters(in: .whitespaces)) { return d }
            default: continue
            }
        }
        return nil
    }

    /// An integer field from an int, a whole double or a numeric string.
    public static func int(_ obj: [String: JSONValue], _ keys: String...) -> Int? {
        for key in keys {
            guard let value = obj[key] else { continue }
            switch value {
            case .int(let n): return n
            case .double(let d) where d.rounded() == d && abs(d) < 1e15: return Int(d)
            case .string(let s): if let n = Int(s.trimmingCharacters(in: .whitespaces)) { return n }
            default: continue
            }
        }
        return nil
    }

    /// A boolean field.
    public static func bool(_ obj: [String: JSONValue], _ keys: String...) -> Bool? {
        for key in keys {
            if case .bool(let b)? = obj[key] { return b }
        }
        return nil
    }

    /// An array of strings, skipping non-strings and blanks.
    public static func strings(_ obj: [String: JSONValue], _ keys: String...) -> [String] {
        for key in keys {
            guard let arr = obj[key]?.arrayVal else { continue }
            return arr.compactMap { $0.trimmedString }.filter { !$0.isEmpty }
        }
        return []
    }

    /// An array of objects, skipping anything else.
    public static func objects(_ obj: [String: JSONValue], _ keys: String...) -> [[String: JSONValue]] {
        for key in keys {
            guard let arr = obj[key]?.arrayVal else { continue }
            return arr.compactMap { $0.objectVal }
        }
        return []
    }
}
