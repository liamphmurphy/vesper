import Foundation

// MARK: - Enums

public enum ReaderHighlightColor: String, CaseIterable, Codable, Sendable, Hashable {
    case yellow
    case green
    case blue
    case pink
    case purple

    public var label: String {
        switch self {
        case .yellow: return "Yellow"
        case .green: return "Green"
        case .blue: return "Blue"
        case .pink: return "Pink"
        case .purple: return "Purple"
        }
    }
}

public enum RetentionRating: Int, CaseIterable, Codable, Sendable, Hashable {
    case again = 1
    case hard = 2
    case good = 3
    case easy = 4

    public var label: String {
        switch self {
        case .again: return "Again"
        case .hard: return "Hard"
        case .good: return "Good"
        case .easy: return "Easy"
        }
    }

    public var shortcut: String {
        String(rawValue)
    }

    public var tone: String {
        switch self {
        case .again: return "blocked"
        case .hard: return "human"
        case .good: return "done"
        case .easy: return "accent"
        }
    }
}

// MARK: - Deep Reader Models

public struct ReaderAnnotation: Codable, Sendable, Equatable, Hashable, Identifiable {
    public var id: String
    public var workspaceId: String
    public var userId: String
    public var sourceKind: String
    public var sourceId: String
    public var sourceTitle: String
    public var sourceUrl: String
    public var quote: String
    public var note: String
    public var color: String
    public var locator: [String: JSONValue]
    public var createdAt: String
    public var updatedAt: String

    public var highlightColor: ReaderHighlightColor {
        ReaderHighlightColor(rawValue: color.lowercased()) ?? .yellow
    }

    enum CodingKeys: String, CodingKey {
        case id, quote, note, color, locator
        case workspaceId = "workspace_id"
        case userId = "user_id"
        case sourceKind = "source_kind"
        case sourceId = "source_id"
        case sourceTitle = "source_title"
        case sourceUrl = "source_url"
        case createdAt = "created_at"
        case updatedAt = "updated_at"
    }

    public init(
        id: String,
        workspaceId: String = "",
        userId: String = "",
        sourceKind: String = "pdf",
        sourceId: String = "",
        sourceTitle: String = "",
        sourceUrl: String = "",
        quote: String = "",
        note: String = "",
        color: String = ReaderHighlightColor.yellow.rawValue,
        locator: [String: JSONValue] = [:],
        createdAt: String = "",
        updatedAt: String = ""
    ) {
        self.id = id
        self.workspaceId = workspaceId
        self.userId = userId
        self.sourceKind = sourceKind
        self.sourceId = sourceId
        self.sourceTitle = sourceTitle
        self.sourceUrl = sourceUrl
        self.quote = quote
        self.note = note
        self.color = color
        self.locator = locator
        self.createdAt = createdAt
        self.updatedAt = updatedAt
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        id = try c.decode(String.self, forKey: .id)
        workspaceId = try c.decodeIfPresent(String.self, forKey: .workspaceId) ?? ""
        userId = try c.decodeIfPresent(String.self, forKey: .userId) ?? ""
        sourceKind = try c.decodeIfPresent(String.self, forKey: .sourceKind) ?? "pdf"
        sourceId = try c.decodeIfPresent(String.self, forKey: .sourceId) ?? ""
        sourceTitle = try c.decodeIfPresent(String.self, forKey: .sourceTitle) ?? ""
        sourceUrl = try c.decodeIfPresent(String.self, forKey: .sourceUrl) ?? ""
        quote = try c.decodeIfPresent(String.self, forKey: .quote) ?? ""
        note = try c.decodeIfPresent(String.self, forKey: .note) ?? ""
        color = try c.decodeIfPresent(String.self, forKey: .color) ?? ReaderHighlightColor.yellow.rawValue
        locator = try c.decodeIfPresent([String: JSONValue].self, forKey: .locator) ?? [:]
        createdAt = try c.decodeIfPresent(String.self, forKey: .createdAt) ?? ""
        updatedAt = try c.decodeIfPresent(String.self, forKey: .updatedAt) ?? ""
    }
}

public struct ReaderAnnotationListResponse: Codable, Sendable, Equatable {
    public var annotations: [ReaderAnnotation]

    public init(annotations: [ReaderAnnotation] = []) {
        self.annotations = annotations
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        annotations = try c.decodeIfPresent([ReaderAnnotation].self, forKey: .annotations) ?? []
    }

    enum CodingKeys: String, CodingKey {
        case annotations
    }
}

public struct CreateReaderAnnotationBody: Codable, Sendable, Equatable {
    public var sourceKind: String
    public var sourceId: String
    public var sourceTitle: String
    public var sourceUrl: String
    public var quote: String
    public var note: String
    public var color: String
    public var locator: [String: JSONValue]

    enum CodingKeys: String, CodingKey {
        case quote, note, color, locator
        case sourceKind = "source_kind"
        case sourceId = "source_id"
        case sourceTitle = "source_title"
        case sourceUrl = "source_url"
    }

    public init(
        sourceKind: String,
        sourceId: String,
        sourceTitle: String = "",
        sourceUrl: String = "",
        quote: String = "",
        note: String = "",
        color: ReaderHighlightColor = .yellow,
        locator: [String: JSONValue] = [:]
    ) {
        self.sourceKind = sourceKind
        self.sourceId = sourceId
        self.sourceTitle = sourceTitle
        self.sourceUrl = sourceUrl
        self.quote = quote
        self.note = note
        self.color = color.rawValue
        self.locator = locator
    }
}

public struct UpdateReaderAnnotationBody: Codable, Sendable, Equatable {
    public var quote: String?
    public var note: String?
    public var color: String?
    public var locator: [String: JSONValue]?

    public init(
        quote: String? = nil,
        note: String? = nil,
        color: String? = nil,
        locator: [String: JSONValue]? = nil
    ) {
        self.quote = quote
        self.note = note
        self.color = color
        self.locator = locator
    }
}

public struct ReaderProgress: Codable, Sendable, Equatable, Hashable {
    public var sourceKind: String
    public var sourceId: String
    public var position: [String: JSONValue]
    public var percent: Double
    public var updatedAt: String?

    enum CodingKeys: String, CodingKey {
        case position, percent
        case sourceKind = "source_kind"
        case sourceId = "source_id"
        case updatedAt = "updated_at"
    }

    public init(
        sourceKind: String = "",
        sourceId: String = "",
        position: [String: JSONValue] = [:],
        percent: Double = 0,
        updatedAt: String? = nil
    ) {
        self.sourceKind = sourceKind
        self.sourceId = sourceId
        self.position = position
        self.percent = percent
        self.updatedAt = updatedAt
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        sourceKind = try c.decodeIfPresent(String.self, forKey: .sourceKind) ?? ""
        sourceId = try c.decodeIfPresent(String.self, forKey: .sourceId) ?? ""
        position = try c.decodeIfPresent([String: JSONValue].self, forKey: .position) ?? [:]
        percent = try c.decodeIfPresent(Double.self, forKey: .percent) ?? 0
        updatedAt = try c.decodeIfPresent(String.self, forKey: .updatedAt)
    }
}

public struct UpsertReaderProgressBody: Codable, Sendable, Equatable {
    public var sourceKind: String
    public var sourceId: String
    public var position: [String: JSONValue]
    public var percent: Double

    enum CodingKeys: String, CodingKey {
        case position, percent
        case sourceKind = "source_kind"
        case sourceId = "source_id"
    }

    public init(
        sourceKind: String,
        sourceId: String,
        position: [String: JSONValue] = [:],
        percent: Double
    ) {
        self.sourceKind = sourceKind
        self.sourceId = sourceId
        self.position = position
        self.percent = percent
    }
}

public struct ReaderArticleView: Codable, Sendable, Equatable, Hashable {
    public var itemId: String?
    public var url: String
    public var title: String
    public var site: String?
    public var markdown: String
    public var wordCount: Int
    public var readingMinutes: Int
    public var offlineFallback: Bool
    public var cached: Bool

    enum CodingKeys: String, CodingKey {
        case url, title, site, markdown, cached
        case itemId = "item_id"
        case wordCount = "word_count"
        case readingMinutes = "reading_minutes"
        case offlineFallback = "offline_fallback"
    }

    public init(
        itemId: String? = nil,
        url: String = "",
        title: String = "",
        site: String? = nil,
        markdown: String = "",
        wordCount: Int = 0,
        readingMinutes: Int = 0,
        offlineFallback: Bool = false,
        cached: Bool = false
    ) {
        self.itemId = itemId
        self.url = url
        self.title = title
        self.site = site
        self.markdown = markdown
        self.wordCount = wordCount
        self.readingMinutes = readingMinutes
        self.offlineFallback = offlineFallback
        self.cached = cached
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        itemId = try c.decodeIfPresent(String.self, forKey: .itemId)
        url = try c.decodeIfPresent(String.self, forKey: .url) ?? ""
        title = try c.decodeIfPresent(String.self, forKey: .title) ?? ""
        site = try c.decodeIfPresent(String.self, forKey: .site)
        markdown = try c.decodeIfPresent(String.self, forKey: .markdown) ?? ""
        wordCount = try c.decodeIfPresent(Int.self, forKey: .wordCount) ?? 0
        readingMinutes = try c.decodeIfPresent(Int.self, forKey: .readingMinutes) ?? 0
        offlineFallback = try c.decodeIfPresent(Bool.self, forKey: .offlineFallback) ?? false
        cached = try c.decodeIfPresent(Bool.self, forKey: .cached) ?? false
    }
}

public struct ReaderTranscriptLine: Codable, Sendable, Equatable, Hashable {
    public var start: Double
    public var dur: Double
    public var text: String
    public var timestamp: String

    public init(start: Double = 0, dur: Double = 0, text: String = "", timestamp: String = "0:00") {
        self.start = start
        self.dur = dur
        self.text = text
        self.timestamp = timestamp
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        start = try c.decodeIfPresent(Double.self, forKey: .start) ?? 0
        dur = try c.decodeIfPresent(Double.self, forKey: .dur) ?? 0
        text = try c.decodeIfPresent(String.self, forKey: .text) ?? ""
        timestamp = try c.decodeIfPresent(String.self, forKey: .timestamp)
            ?? ReaderRetentionLogic.formatTimestamp(start)
    }

    enum CodingKeys: String, CodingKey {
        case start, dur, text, timestamp
    }
}

public struct ReaderTranscriptView: Codable, Sendable, Equatable, Hashable {
    public var itemId: String?
    public var videoId: String
    public var url: String
    public var title: String
    public var channel: String?
    public var lengthSeconds: Int
    public var language: String
    public var autoGenerated: Bool
    public var languages: [String]
    public var lines: [ReaderTranscriptLine]

    enum CodingKeys: String, CodingKey {
        case url, title, channel, language, languages, lines
        case itemId = "item_id"
        case videoId = "video_id"
        case lengthSeconds = "length_seconds"
        case autoGenerated = "auto_generated"
    }

    public init(
        itemId: String? = nil,
        videoId: String = "",
        url: String = "",
        title: String = "",
        channel: String? = nil,
        lengthSeconds: Int = 0,
        language: String = "",
        autoGenerated: Bool = false,
        languages: [String] = [],
        lines: [ReaderTranscriptLine] = []
    ) {
        self.itemId = itemId
        self.videoId = videoId
        self.url = url
        self.title = title
        self.channel = channel
        self.lengthSeconds = lengthSeconds
        self.language = language
        self.autoGenerated = autoGenerated
        self.languages = languages
        self.lines = lines
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        itemId = try c.decodeIfPresent(String.self, forKey: .itemId)
        videoId = try c.decodeIfPresent(String.self, forKey: .videoId) ?? ""
        url = try c.decodeIfPresent(String.self, forKey: .url) ?? ""
        title = try c.decodeIfPresent(String.self, forKey: .title) ?? ""
        channel = try c.decodeIfPresent(String.self, forKey: .channel)
        lengthSeconds = try c.decodeIfPresent(Int.self, forKey: .lengthSeconds) ?? 0
        language = try c.decodeIfPresent(String.self, forKey: .language) ?? ""
        autoGenerated = try c.decodeIfPresent(Bool.self, forKey: .autoGenerated) ?? false
        languages = try c.decodeIfPresent([String].self, forKey: .languages) ?? []
        lines = try c.decodeIfPresent([ReaderTranscriptLine].self, forKey: .lines) ?? []
    }
}

// MARK: - FSRS-5 Active Retention Models

public struct RetentionCard: Codable, Sendable, Equatable, Hashable, Identifiable {
    public var id: String
    public var deck: String
    public var front: String
    public var back: String
    public var hint: String
    public var tags: [String]
    public var sourceKind: String
    public var sourceId: String
    public var sourceTitle: String
    public var annotationId: String?
    public var courseId: String?
    public var lessonKey: String?
    public var state: String
    public var stability: Double
    public var difficulty: Double
    public var elapsedDays: Double
    public var scheduledDays: Double
    public var reps: Int
    public var lapses: Int
    public var dueAt: String
    public var lastReviewAt: String?
    public var suspended: Bool
    public var createdAt: String
    public var updatedAt: String

    enum CodingKeys: String, CodingKey {
        case id, deck, front, back, hint, tags, state, stability, difficulty, reps, lapses, suspended
        case sourceKind = "source_kind"
        case sourceId = "source_id"
        case sourceTitle = "source_title"
        case annotationId = "annotation_id"
        case courseId = "course_id"
        case lessonKey = "lesson_key"
        case elapsedDays = "elapsed_days"
        case scheduledDays = "scheduled_days"
        case dueAt = "due_at"
        case lastReviewAt = "last_review_at"
        case createdAt = "created_at"
        case updatedAt = "updated_at"
    }

    public init(
        id: String,
        deck: String = "General",
        front: String = "",
        back: String = "",
        hint: String = "",
        tags: [String] = [],
        sourceKind: String = "",
        sourceId: String = "",
        sourceTitle: String = "",
        annotationId: String? = nil,
        courseId: String? = nil,
        lessonKey: String? = nil,
        state: String = "new",
        stability: Double = 0,
        difficulty: Double = 0,
        elapsedDays: Double = 0,
        scheduledDays: Double = 0,
        reps: Int = 0,
        lapses: Int = 0,
        dueAt: String = "",
        lastReviewAt: String? = nil,
        suspended: Bool = false,
        createdAt: String = "",
        updatedAt: String = ""
    ) {
        self.id = id
        self.deck = deck
        self.front = front
        self.back = back
        self.hint = hint
        self.tags = tags
        self.sourceKind = sourceKind
        self.sourceId = sourceId
        self.sourceTitle = sourceTitle
        self.annotationId = annotationId
        self.courseId = courseId
        self.lessonKey = lessonKey
        self.state = state
        self.stability = stability
        self.difficulty = difficulty
        self.elapsedDays = elapsedDays
        self.scheduledDays = scheduledDays
        self.reps = reps
        self.lapses = lapses
        self.dueAt = dueAt
        self.lastReviewAt = lastReviewAt
        self.suspended = suspended
        self.createdAt = createdAt
        self.updatedAt = updatedAt
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        id = try c.decode(String.self, forKey: .id)
        deck = try c.decodeIfPresent(String.self, forKey: .deck) ?? "General"
        front = try c.decodeIfPresent(String.self, forKey: .front) ?? ""
        back = try c.decodeIfPresent(String.self, forKey: .back) ?? ""
        hint = try c.decodeIfPresent(String.self, forKey: .hint) ?? ""
        tags = try c.decodeIfPresent([String].self, forKey: .tags) ?? []
        sourceKind = try c.decodeIfPresent(String.self, forKey: .sourceKind) ?? ""
        sourceId = try c.decodeIfPresent(String.self, forKey: .sourceId) ?? ""
        sourceTitle = try c.decodeIfPresent(String.self, forKey: .sourceTitle) ?? ""
        annotationId = try c.decodeIfPresent(String.self, forKey: .annotationId)
        courseId = try c.decodeIfPresent(String.self, forKey: .courseId)
        lessonKey = try c.decodeIfPresent(String.self, forKey: .lessonKey)
        state = try c.decodeIfPresent(String.self, forKey: .state) ?? "new"
        stability = try c.decodeIfPresent(Double.self, forKey: .stability) ?? 0
        difficulty = try c.decodeIfPresent(Double.self, forKey: .difficulty) ?? 0
        elapsedDays = try c.decodeIfPresent(Double.self, forKey: .elapsedDays) ?? 0
        scheduledDays = try c.decodeIfPresent(Double.self, forKey: .scheduledDays) ?? 0
        reps = try c.decodeIfPresent(Int.self, forKey: .reps) ?? 0
        lapses = try c.decodeIfPresent(Int.self, forKey: .lapses) ?? 0
        dueAt = try c.decodeIfPresent(String.self, forKey: .dueAt) ?? ""
        lastReviewAt = try c.decodeIfPresent(String.self, forKey: .lastReviewAt)
        suspended = try c.decodeIfPresent(Bool.self, forKey: .suspended) ?? false
        createdAt = try c.decodeIfPresent(String.self, forKey: .createdAt) ?? ""
        updatedAt = try c.decodeIfPresent(String.self, forKey: .updatedAt) ?? ""
    }
}

public struct RetentionCardListResponse: Codable, Sendable, Equatable {
    public var cards: [RetentionCard]

    public init(cards: [RetentionCard] = []) {
        self.cards = cards
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        cards = try c.decodeIfPresent([RetentionCard].self, forKey: .cards) ?? []
    }

    enum CodingKeys: String, CodingKey {
        case cards
    }
}

public struct CreateRetentionCardBody: Codable, Sendable, Equatable {
    public var deck: String
    public var front: String
    public var back: String
    public var hint: String
    public var tags: [String]
    public var sourceKind: String
    public var sourceId: String
    public var sourceTitle: String
    public var annotationId: String?
    public var courseId: String?
    public var lessonKey: String

    enum CodingKeys: String, CodingKey {
        case deck, front, back, hint, tags
        case sourceKind = "source_kind"
        case sourceId = "source_id"
        case sourceTitle = "source_title"
        case annotationId = "annotation_id"
        case courseId = "course_id"
        case lessonKey = "lesson_key"
    }

    public init(
        deck: String = "General",
        front: String,
        back: String,
        hint: String = "",
        tags: [String] = [],
        sourceKind: String = "",
        sourceId: String = "",
        sourceTitle: String = "",
        annotationId: String? = nil,
        courseId: String? = nil,
        lessonKey: String = ""
    ) {
        self.deck = deck
        self.front = front
        self.back = back
        self.hint = hint
        self.tags = tags
        self.sourceKind = sourceKind
        self.sourceId = sourceId
        self.sourceTitle = sourceTitle
        self.annotationId = annotationId
        self.courseId = courseId
        self.lessonKey = lessonKey
    }
}

public struct UpdateRetentionCardBody: Codable, Sendable, Equatable {
    public var deck: String?
    public var front: String?
    public var back: String?
    public var hint: String?
    public var tags: [String]?
    public var suspended: Bool?

    public init(
        deck: String? = nil,
        front: String? = nil,
        back: String? = nil,
        hint: String? = nil,
        tags: [String]? = nil,
        suspended: Bool? = nil
    ) {
        self.deck = deck
        self.front = front
        self.back = back
        self.hint = hint
        self.tags = tags
        self.suspended = suspended
    }
}

public struct RetentionIntervalPreviews: Codable, Sendable, Equatable, Hashable {
    public var again: String
    public var hard: String
    public var good: String
    public var easy: String

    public init(again: String = "1m", hard: String = "6m", good: String = "10m", easy: String = "4d") {
        self.again = again
        self.hard = hard
        self.good = good
        self.easy = easy
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        again = try c.decodeIfPresent(String.self, forKey: .again) ?? ""
        hard = try c.decodeIfPresent(String.self, forKey: .hard) ?? ""
        good = try c.decodeIfPresent(String.self, forKey: .good) ?? ""
        easy = try c.decodeIfPresent(String.self, forKey: .easy) ?? ""
    }

    public func interval(for rating: RetentionRating) -> String {
        switch rating {
        case .again: return again
        case .hard: return hard
        case .good: return good
        case .easy: return easy
        }
    }

    enum CodingKeys: String, CodingKey {
        case again, hard, good, easy
    }
}

public struct RetentionQueueItem: Codable, Sendable, Equatable, Hashable, Identifiable {
    public var id: String { card.id }
    public var card: RetentionCard
    public var retrievability: Double
    public var previews: RetentionIntervalPreviews

    public init(
        card: RetentionCard,
        retrievability: Double = 1.0,
        previews: RetentionIntervalPreviews = RetentionIntervalPreviews()
    ) {
        self.card = card
        self.retrievability = retrievability
        self.previews = previews
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        card = try c.decode(RetentionCard.self, forKey: .card)
        retrievability = try c.decodeIfPresent(Double.self, forKey: .retrievability) ?? 1.0
        previews = try c.decodeIfPresent(RetentionIntervalPreviews.self, forKey: .previews) ?? RetentionIntervalPreviews()
    }

    enum CodingKeys: String, CodingKey {
        case card, retrievability, previews
    }
}

public struct RetentionDeckSummary: Codable, Sendable, Equatable, Hashable, Identifiable {
    public var id: String { name }
    public var name: String
    public var total: Int
    public var due: Int
    public var newCount: Int
    public var reviewCount: Int

    enum CodingKeys: String, CodingKey {
        case name, total, due
        case newCount = "new_count"
        case reviewCount = "review_count"
    }

    public init(name: String, total: Int = 0, due: Int = 0, newCount: Int = 0, reviewCount: Int = 0) {
        self.name = name
        self.total = total
        self.due = due
        self.newCount = newCount
        self.reviewCount = reviewCount
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        name = try c.decodeIfPresent(String.self, forKey: .name) ?? ""
        total = try c.decodeIfPresent(Int.self, forKey: .total) ?? 0
        due = try c.decodeIfPresent(Int.self, forKey: .due) ?? 0
        newCount = try c.decodeIfPresent(Int.self, forKey: .newCount) ?? 0
        reviewCount = try c.decodeIfPresent(Int.self, forKey: .reviewCount) ?? 0
    }
}

public struct RetentionStats: Codable, Sendable, Equatable, Hashable {
    public var totalCards: Int
    public var dueNow: Int
    public var newCount: Int
    public var learningCount: Int
    public var reviewCount: Int
    public var reviewedToday: Int
    public var streakDays: Int
    public var avgRetrievability: Double
    public var decks: [RetentionDeckSummary]

    enum CodingKeys: String, CodingKey {
        case decks
        case totalCards = "total_cards"
        case dueNow = "due_now"
        case newCount = "new_count"
        case learningCount = "learning_count"
        case reviewCount = "review_count"
        case reviewedToday = "reviewed_today"
        case streakDays = "streak_days"
        case avgRetrievability = "avg_retrievability"
    }

    public init(
        totalCards: Int = 0,
        dueNow: Int = 0,
        newCount: Int = 0,
        learningCount: Int = 0,
        reviewCount: Int = 0,
        reviewedToday: Int = 0,
        streakDays: Int = 0,
        avgRetrievability: Double = 0,
        decks: [RetentionDeckSummary] = []
    ) {
        self.totalCards = totalCards
        self.dueNow = dueNow
        self.newCount = newCount
        self.learningCount = learningCount
        self.reviewCount = reviewCount
        self.reviewedToday = reviewedToday
        self.streakDays = streakDays
        self.avgRetrievability = avgRetrievability
        self.decks = decks
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        totalCards = try c.decodeIfPresent(Int.self, forKey: .totalCards) ?? 0
        dueNow = try c.decodeIfPresent(Int.self, forKey: .dueNow) ?? 0
        newCount = try c.decodeIfPresent(Int.self, forKey: .newCount) ?? 0
        learningCount = try c.decodeIfPresent(Int.self, forKey: .learningCount) ?? 0
        reviewCount = try c.decodeIfPresent(Int.self, forKey: .reviewCount) ?? 0
        reviewedToday = try c.decodeIfPresent(Int.self, forKey: .reviewedToday) ?? 0
        streakDays = try c.decodeIfPresent(Int.self, forKey: .streakDays) ?? 0
        avgRetrievability = try c.decodeIfPresent(Double.self, forKey: .avgRetrievability) ?? 0
        decks = try c.decodeIfPresent([RetentionDeckSummary].self, forKey: .decks) ?? []
    }
}

public struct RetentionQueueResponse: Codable, Sendable, Equatable, Hashable {
    public var due: [RetentionQueueItem]
    public var stats: RetentionStats

    public init(due: [RetentionQueueItem] = [], stats: RetentionStats = RetentionStats()) {
        self.due = due
        self.stats = stats
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        due = try c.decodeIfPresent([RetentionQueueItem].self, forKey: .due) ?? []
        stats = try c.decodeIfPresent(RetentionStats.self, forKey: .stats) ?? RetentionStats()
    }

    enum CodingKeys: String, CodingKey {
        case due, stats
    }
}

public struct ReviewRetentionCardBody: Codable, Sendable, Equatable {
    public var rating: Int
    public var durationMs: Int

    enum CodingKeys: String, CodingKey {
        case rating
        case durationMs = "duration_ms"
    }

    public init(rating: RetentionRating, durationMs: Int) {
        self.rating = rating.rawValue
        self.durationMs = max(0, durationMs)
    }
}

public struct RetentionReviewResult: Codable, Sendable, Equatable, Hashable {
    public var card: RetentionCard
    public var nextInterval: String
    public var previews: RetentionIntervalPreviews

    enum CodingKeys: String, CodingKey {
        case card, previews
        case nextInterval = "next_interval"
    }

    public init(
        card: RetentionCard,
        nextInterval: String = "",
        previews: RetentionIntervalPreviews = RetentionIntervalPreviews()
    ) {
        self.card = card
        self.nextInterval = nextInterval
        self.previews = previews
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        card = try c.decode(RetentionCard.self, forKey: .card)
        nextInterval = try c.decodeIfPresent(String.self, forKey: .nextInterval) ?? ""
        previews = try c.decodeIfPresent(RetentionIntervalPreviews.self, forKey: .previews) ?? RetentionIntervalPreviews()
    }
}

public struct RetentionSeedCourseResult: Codable, Sendable, Equatable, Hashable {
    public var created: Int
    public var skipped: Int
    public var deck: String
    public var cards: [RetentionCard]

    public init(created: Int = 0, skipped: Int = 0, deck: String = "", cards: [RetentionCard] = []) {
        self.created = created
        self.skipped = skipped
        self.deck = deck
        self.cards = cards
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        created = try c.decodeIfPresent(Int.self, forKey: .created) ?? 0
        skipped = try c.decodeIfPresent(Int.self, forKey: .skipped) ?? 0
        deck = try c.decodeIfPresent(String.self, forKey: .deck) ?? ""
        cards = try c.decodeIfPresent([RetentionCard].self, forKey: .cards) ?? []
    }

    enum CodingKeys: String, CodingKey {
        case created, skipped, deck, cards
    }
}

public struct CreateCardFromAnnotationBody: Codable, Sendable, Equatable {
    public var front: String?
    public var back: String?
    public var deck: String?

    public init(front: String? = nil, back: String? = nil, deck: String? = nil) {
        self.front = front
        self.back = back
        self.deck = deck
    }
}

// MARK: - API Request Builders

public enum ReaderRetentionAPI {
    public static let readerInvalidation = QueryInvalidation(prefixes: [["reader"]])
    public static let retentionInvalidation = QueryInvalidation(prefixes: [["retention"]])

    // --- Annotations ---

    /// GET /api/v1/reader/annotations
    public static func listAnnotations(
        sourceKind: String? = nil,
        sourceId: String? = nil,
        query: String? = nil,
        limit: Int? = nil
    ) -> APIRequest<ReaderAnnotationListResponse> {
        var params: [URLQueryItem] = []
        APIQuery.append(&params, "source_kind", sourceKind)
        APIQuery.append(&params, "source_id", sourceId)
        APIQuery.append(&params, "q", query)
        APIQuery.append(&params, "limit", limit)
        return APIRequest(
            method: "GET",
            template: "/reader/annotations",
            path: "/api/v1/reader/annotations",
            query: params,
            decode: .json
        )
    }

    /// POST /api/v1/reader/annotations
    public static func createAnnotation(_ body: CreateReaderAnnotationBody) -> APIRequest<ReaderAnnotation> {
        APIRequest(
            method: "POST",
            template: "/reader/annotations",
            path: "/api/v1/reader/annotations",
            body: .json(body),
            decode: .json
        )
    }

    /// PATCH /api/v1/reader/annotations/{id}
    public static func updateAnnotation(id: String, _ body: UpdateReaderAnnotationBody) -> APIRequest<ReaderAnnotation> {
        APIRequest(
            method: "PATCH",
            template: "/reader/annotations/{id}",
            path: "/api/v1/reader/annotations/\(APIPath.escape(id))",
            body: .json(body),
            decode: .json
        )
    }

    /// DELETE /api/v1/reader/annotations/{id} (204 No Content)
    public static func deleteAnnotation(id: String) -> APIRequest<APIEmpty> {
        APIRequest(
            method: "DELETE",
            template: "/reader/annotations/{id}",
            path: "/api/v1/reader/annotations/\(APIPath.escape(id))",
            decode: .empty
        )
    }

    // --- Reading Progress ---

    /// GET /api/v1/reader/progress
    public static func getProgress(sourceKind: String, sourceId: String) -> APIRequest<ReaderProgress> {
        var params: [URLQueryItem] = []
        APIQuery.append(&params, "source_kind", sourceKind)
        APIQuery.append(&params, "source_id", sourceId)
        return APIRequest(
            method: "GET",
            template: "/reader/progress",
            path: "/api/v1/reader/progress",
            query: params,
            decode: .json
        )
    }

    /// PUT /api/v1/reader/progress
    public static func upsertProgress(_ body: UpsertReaderProgressBody) -> APIRequest<ReaderProgress> {
        APIRequest(
            method: "PUT",
            template: "/reader/progress",
            path: "/api/v1/reader/progress",
            body: .json(body),
            decode: .json
        )
    }

    // --- Offline Article & Timed Video Transcript ---

    /// GET /api/v1/reader/article
    public static func getArticle(itemId: String? = nil, url: String? = nil) -> APIRequest<ReaderArticleView> {
        var params: [URLQueryItem] = []
        APIQuery.append(&params, "item_id", itemId)
        APIQuery.append(&params, "url", url)
        return APIRequest(
            method: "GET",
            template: "/reader/article",
            path: "/api/v1/reader/article",
            query: params,
            decode: .json
        )
    }

    /// GET /api/v1/reader/transcript
    public static func getTranscript(
        itemId: String? = nil,
        url: String? = nil,
        lang: String? = nil
    ) -> APIRequest<ReaderTranscriptView> {
        var params: [URLQueryItem] = []
        APIQuery.append(&params, "item_id", itemId)
        APIQuery.append(&params, "url", url)
        APIQuery.append(&params, "lang", lang)
        return APIRequest(
            method: "GET",
            template: "/reader/transcript",
            path: "/api/v1/reader/transcript",
            query: params,
            decode: .json
        )
    }

    // --- FSRS-5 Active Retention ---

    /// GET /api/v1/retention/cards
    public static func listCards(
        deck: String? = nil,
        state: String? = nil,
        dueOnly: Bool? = nil,
        includeSuspended: Bool? = nil,
        query: String? = nil,
        limit: Int? = nil
    ) -> APIRequest<RetentionCardListResponse> {
        var params: [URLQueryItem] = []
        APIQuery.append(&params, "deck", deck)
        APIQuery.append(&params, "state", state)
        APIQuery.append(&params, "due_only", dueOnly)
        APIQuery.append(&params, "include_suspended", includeSuspended)
        APIQuery.append(&params, "q", query)
        APIQuery.append(&params, "limit", limit)
        return APIRequest(
            method: "GET",
            template: "/retention/cards",
            path: "/api/v1/retention/cards",
            query: params,
            decode: .json
        )
    }

    /// POST /api/v1/retention/cards
    public static func createCard(_ body: CreateRetentionCardBody) -> APIRequest<RetentionCard> {
        APIRequest(
            method: "POST",
            template: "/retention/cards",
            path: "/api/v1/retention/cards",
            body: .json(body),
            decode: .json
        )
    }

    /// PATCH /api/v1/retention/cards/{id}
    public static func updateCard(id: String, _ body: UpdateRetentionCardBody) -> APIRequest<RetentionCard> {
        APIRequest(
            method: "PATCH",
            template: "/retention/cards/{id}",
            path: "/api/v1/retention/cards/\(APIPath.escape(id))",
            body: .json(body),
            decode: .json
        )
    }

    /// DELETE /api/v1/retention/cards/{id} (204 No Content)
    public static func deleteCard(id: String) -> APIRequest<APIEmpty> {
        APIRequest(
            method: "DELETE",
            template: "/retention/cards/{id}",
            path: "/api/v1/retention/cards/\(APIPath.escape(id))",
            decode: .empty
        )
    }

    /// GET /api/v1/retention/queue
    public static func getQueue(deck: String? = nil, limit: Int? = nil) -> APIRequest<RetentionQueueResponse> {
        var params: [URLQueryItem] = []
        APIQuery.append(&params, "deck", deck)
        APIQuery.append(&params, "limit", limit)
        return APIRequest(
            method: "GET",
            template: "/retention/queue",
            path: "/api/v1/retention/queue",
            query: params,
            decode: .json
        )
    }

    /// POST /api/v1/retention/cards/{id}/review
    public static func reviewCard(
        id: String,
        rating: RetentionRating,
        durationMs: Int
    ) -> APIRequest<RetentionReviewResult> {
        APIRequest(
            method: "POST",
            template: "/retention/cards/{id}/review",
            path: "/api/v1/retention/cards/\(APIPath.escape(id))/review",
            body: .json(ReviewRetentionCardBody(rating: rating, durationMs: durationMs)),
            decode: .json
        )
    }

    /// POST /api/v1/retention/cards/from-course/{courseId}
    public static func seedCardsFromCourse(courseId: String) -> APIRequest<RetentionSeedCourseResult> {
        APIRequest(
            method: "POST",
            template: "/retention/cards/from-course/{courseId}",
            path: "/api/v1/retention/cards/from-course/\(APIPath.escape(courseId))",
            decode: .json
        )
    }

    /// POST /api/v1/retention/cards/from-annotation/{annotationId}
    public static func createCardFromAnnotation(
        annotationId: String,
        front: String? = nil,
        back: String? = nil,
        deck: String? = nil
    ) -> APIRequest<RetentionCard> {
        APIRequest(
            method: "POST",
            template: "/retention/cards/from-annotation/{annotationId}",
            path: "/api/v1/retention/cards/from-annotation/\(APIPath.escape(annotationId))",
            body: .json(CreateCardFromAnnotationBody(front: front, back: back, deck: deck)),
            decode: .json
        )
    }
}

// MARK: - Pure Logic Helpers

public enum ReaderRetentionLogic: Sendable {
    /// Formats a duration in seconds as `MM:SS` or `H:MM:SS`.
    public static func formatTimestamp(_ seconds: Double) -> String {
        guard seconds.isFinite, seconds > 0 else { return "0:00" }
        let total = Int(seconds.rounded(.down))
        let hours = total / 3600
        let minutes = (total % 3600) / 60
        let secs = total % 60
        if hours > 0 {
            return String(format: "%d:%02d:%02d", hours, minutes, secs)
        }
        return String(format: "%d:%02d", minutes, secs)
    }

    /// Builds a YouTube URL pointing to `startSeconds` (preserving existing query params when possible).
    public static func youtubeTimestampURL(baseURL: String, videoId: String, startSeconds: Double) -> String {
        let sec = max(0, Int((startSeconds.isFinite ? startSeconds : 0).rounded(.down)))
        let trimmedBase = baseURL.trimmingCharacters(in: .whitespacesAndNewlines)
        if !trimmedBase.isEmpty, var comps = URLComponents(string: trimmedBase) {
            var items = comps.queryItems ?? []
            items.removeAll { $0.name == "t" }
            items.append(URLQueryItem(name: "t", value: String(sec)))
            comps.queryItems = items
            if let resolved = comps.string {
                return resolved
            }
        }
        let cleanId = videoId.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !cleanId.isEmpty else { return trimmedBase }
        return "https://www.youtube.com/watch?v=\(cleanId)&t=\(sec)"
    }

    /// Case-insensitive filter across transcript cue text and timestamp labels.
    public static func filterTranscriptLines(_ lines: [ReaderTranscriptLine], query: String) -> [ReaderTranscriptLine] {
        let q = query.trimmingCharacters(in: .whitespacesAndNewlines).lowercased()
        guard !q.isEmpty else { return lines }
        return lines.filter { line in
            line.text.lowercased().contains(q) || line.timestamp.lowercased().contains(q)
        }
    }

    /// Formats a 0...1 retrievability probability as a rounded percentage string (e.g., `"88%"`).
    public static func retrievabilityPercent(_ r: Double) -> String {
        guard r.isFinite else { return "0%" }
        let clamped = max(0, min(1, r))
        return "\(Int((clamped * 100).rounded()))%"
    }

    /// Builds a PDF annotation locator dictionary from a 0-based page index and normalized/page-space rect quadruples `[x, y, w, h]`.
    public static func pdfLocator(pageIndex: Int, rects: [[Double]]) -> [String: JSONValue] {
        let encodedRects: [JSONValue] = rects.map { rect in
            .array(rect.map { .double($0) })
        }
        return [
            "page_index": .int(max(0, pageIndex)),
            "rects": .array(encodedRects),
        ]
    }

    /// Extracts the 0-based PDF page index from an annotation locator, if present.
    /// Accepts canonical 0-based `page_index` as well as 1-based `page` emitted by external tools.
    public static func pdfPageIndex(from locator: [String: JSONValue]) -> Int? {
        if let value = locator["page_index"] {
            return parseNonNegativeInt(value)
        }
        if let value = locator["page"], let oneBased = parseNonNegativeInt(value) {
            return max(0, oneBased - 1)
        }
        return nil
    }

    private static func parseNonNegativeInt(_ value: JSONValue) -> Int? {
        switch value {
        case .int(let i):
            return i >= 0 ? i : nil
        case .double(let d) where d.isFinite && d >= 0:
            return Int(d)
        case .string(let s):
            if let i = Int(s.trimmingCharacters(in: .whitespacesAndNewlines)), i >= 0 {
                return i
            }
            return nil
        default:
            return nil
        }
    }

    /// Extracts saved PDF highlight rectangles `[x, y, w, h]` from an annotation locator.
    public static func pdfRects(from locator: [String: JSONValue]) -> [[Double]] {
        guard case .array(let outer) = locator["rects"] else { return [] }
        return outer.compactMap { item -> [Double]? in
            guard case .array(let coords) = item, coords.count == 4 else { return nil }
            let nums: [Double] = coords.compactMap { v in
                switch v {
                case .double(let d) where d.isFinite: return d
                case .int(let i): return Double(i)
                default: return nil
                }
            }
            return nums.count == 4 ? nums : nil
        }
    }

    /// Formats a clean prompt for asking a persona about a highlighted passage and optional margin note.
    public static func askPersonaPrompt(sourceTitle: String, quote: String, note: String?) -> String {
        let title = sourceTitle.trimmingCharacters(in: .whitespacesAndNewlines)
        let cleanQuote = quote.trimmingCharacters(in: .whitespacesAndNewlines)
        let cleanNote = note?.trimmingCharacters(in: .whitespacesAndNewlines) ?? ""

        var parts: [String] = []
        if !title.isEmpty {
            parts.append("From \"\(title)\":")
        }
        if !cleanQuote.isEmpty {
            parts.append("> \(cleanQuote)")
        }
        if !cleanNote.isEmpty {
            parts.append("My note: \(cleanNote)")
        }
        parts.append("Can you help me unpack this and connect it to what I'm working on?")
        return parts.joined(separator: "\n\n")
    }
}
