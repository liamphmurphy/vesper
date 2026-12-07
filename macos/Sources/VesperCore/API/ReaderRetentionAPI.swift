import Foundation
import VesperClient

// MARK: - Enums

extension ReaderHighlightColor {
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

extension CreateReaderAnnotationBody {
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
        self.init(
            sourceKind: sourceKind,
            sourceId: sourceId,
            sourceTitle: sourceTitle,
            sourceUrl: sourceUrl,
            quote: quote,
            note: note,
            color: color.rawValue,
            locator: locator
        )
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


extension RetentionIntervalPreviews {
    public func interval(for rating: RetentionRating) -> String {
        switch rating {
        case .again: return again
        case .hard: return hard
        case .good: return good
        case .easy: return easy
        }
    }
}

extension RetentionQueueItem: Identifiable {
    public var id: String { card.id }
}

extension RetentionDeckSummary: Identifiable {
    public var id: String { name }
}


extension ReviewRetentionCardBody {
    public init(rating: RetentionRating, durationMs: Int) {
        self.init(rating: rating.rawValue, durationMs: max(0, durationMs))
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
        .get("/reader/annotations", query: APIQuery.items(
            ("source_kind", sourceKind),
            ("source_id", sourceId),
            ("q", query),
            ("limit", limit)
        ))
    }

    /// POST /api/v1/reader/annotations
    public static func createAnnotation(_ body: CreateReaderAnnotationBody) -> APIRequest<ReaderAnnotation> {
        .post("/reader/annotations", body: .json(body))
    }

    /// PATCH /api/v1/reader/annotations/{id}
    public static func updateAnnotation(id: String, _ body: UpdateReaderAnnotationBody) -> APIRequest<ReaderAnnotation> {
        .patch("/reader/annotations/\(APIPath.escape(id))", template: "/reader/annotations/{id}", body: .json(body))
    }

    /// DELETE /api/v1/reader/annotations/{id} (204 No Content)
    public static func deleteAnnotation(id: String) -> APIRequest<APIEmpty> {
        .delete("/reader/annotations/\(APIPath.escape(id))", template: "/reader/annotations/{id}", decode: .empty)
    }

    // --- Reading Progress ---

    /// GET /api/v1/reader/progress
    public static func getProgress(sourceKind: String, sourceId: String) -> APIRequest<ReaderProgress> {
        .get("/reader/progress", query: APIQuery.items(
            ("source_kind", sourceKind),
            ("source_id", sourceId)
        ))
    }

    /// PUT /api/v1/reader/progress
    public static func upsertProgress(_ body: UpsertReaderProgressBody) -> APIRequest<ReaderProgress> {
        .put("/reader/progress", body: .json(body))
    }

    // --- Offline Article & Timed Video Transcript ---

    /// GET /api/v1/reader/article
    public static func getArticle(itemId: String? = nil, url: String? = nil) -> APIRequest<ReaderArticleView> {
        .get("/reader/article", query: APIQuery.items(("item_id", itemId), ("url", url)))
    }

    /// GET /api/v1/reader/transcript
    public static func getTranscript(
        itemId: String? = nil,
        url: String? = nil,
        lang: String? = nil
    ) -> APIRequest<ReaderTranscriptView> {
        .get("/reader/transcript", query: APIQuery.items(("item_id", itemId), ("url", url), ("lang", lang)))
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
        .get("/retention/cards", query: APIQuery.items(
            ("deck", deck),
            ("state", state),
            ("due_only", dueOnly),
            ("include_suspended", includeSuspended),
            ("q", query),
            ("limit", limit)
        ))
    }

    /// POST /api/v1/retention/cards
    public static func createCard(_ body: CreateRetentionCardBody) -> APIRequest<RetentionCard> {
        .post("/retention/cards", body: .json(body))
    }

    /// PATCH /api/v1/retention/cards/{id}
    public static func updateCard(id: String, _ body: UpdateRetentionCardBody) -> APIRequest<RetentionCard> {
        .patch("/retention/cards/\(APIPath.escape(id))", template: "/retention/cards/{id}", body: .json(body))
    }

    /// DELETE /api/v1/retention/cards/{id} (204 No Content)
    public static func deleteCard(id: String) -> APIRequest<APIEmpty> {
        .delete("/retention/cards/\(APIPath.escape(id))", template: "/retention/cards/{id}", decode: .empty)
    }

    /// GET /api/v1/retention/queue
    public static func getQueue(deck: String? = nil, limit: Int? = nil) -> APIRequest<RetentionQueueResponse> {
        .get("/retention/queue", query: APIQuery.items(("deck", deck), ("limit", limit)))
    }

    /// POST /api/v1/retention/cards/{id}/review
    public static func reviewCard(
        id: String,
        rating: RetentionRating,
        durationMs: Int
    ) -> APIRequest<RetentionReviewResult> {
        .post(
            "/retention/cards/\(APIPath.escape(id))/review",
            template: "/retention/cards/{id}/review",
            body: .json(ReviewRetentionCardBody(rating: rating, durationMs: durationMs))
        )
    }

    /// POST /api/v1/retention/cards/from-course/{courseId}
    public static func seedCardsFromCourse(courseId: String) -> APIRequest<RetentionSeedCourseResult> {
        .post(
            "/retention/cards/from-course/\(APIPath.escape(courseId))",
            template: "/retention/cards/from-course/{courseId}"
        )
    }

    /// POST /api/v1/retention/cards/from-annotation/{annotationId}
    public static func createCardFromAnnotation(
        annotationId: String,
        front: String? = nil,
        back: String? = nil,
        deck: String? = nil
    ) -> APIRequest<RetentionCard> {
        .post(
            "/retention/cards/from-annotation/\(APIPath.escape(annotationId))",
            template: "/retention/cards/from-annotation/{annotationId}",
            body: .json(CreateCardFromAnnotationBody(front: front, back: back, deck: deck))
        )
    }
}

// MARK: - Pure Logic Helpers

public enum ReaderRetentionLogic: Sendable {
    private static func encodeLocatorJSON(_ locator: [String: JSONValue]) -> String {
        guard let data = try? JSONEncoder().encode(locator),
              let str = String(data: data, encoding: .utf8)
        else { return "{}" }
        return str
    }

    /// Formats a duration in seconds as `MM:SS` or `H:MM:SS`.
    public static func formatTimestamp(_ seconds: Double) -> String {
        guard seconds.isFinite, seconds > 0 else { return "0:00" }
        return klReaderFormatTimestamp(seconds: seconds)
    }

    /// Builds a YouTube URL pointing to `startSeconds` (preserving existing query params when possible).
    public static func youtubeTimestampURL(baseURL: String, videoId: String, startSeconds: Double) -> String {
        let safeSecs = startSeconds.isFinite ? startSeconds : 0
        return klReaderYoutubeTimestampUrl(baseUrl: baseURL, videoId: videoId, startSeconds: safeSecs)
    }

    /// Case-insensitive filter across transcript cue text and timestamp labels.
    public static func filterTranscriptLines(_ lines: [ReaderTranscriptLine], query: String) -> [ReaderTranscriptLine] {
        klReaderFilterTranscriptLines(
            lines: lines.map { KlReaderTranscriptLine(start: $0.start, dur: $0.dur, text: $0.text, timestamp: $0.timestamp) },
            query: query
        ).map { ReaderTranscriptLine(start: $0.start, dur: $0.dur, text: $0.text, timestamp: $0.timestamp) }
    }

    /// Formats a 0...1 retrievability probability as a rounded percentage string (e.g., `"88%"`).
    public static func retrievabilityPercent(_ r: Double) -> String {
        guard r.isFinite else { return "0%" }
        return klReaderRetrievabilityPercent(r: r)
    }

    /// Computes FSRS-5 power-law forgetting curve R(t, S) in Rust.
    public static func fsrsRetrievability(elapsedDays: Double, stability: Double) -> Double {
        klReaderFsrsRetrievability(elapsedDays: elapsedDays, stability: stability)
    }

    /// Formats a scheduling duration in seconds as `"1m"`, `"10m"`, `"2d"`, `"1.4mo"`, or `"1.2y"`.
    public static func formatInterval(seconds: Double) -> String {
        let safe = seconds.isFinite ? seconds : 0
        return klReaderFsrsFormatInterval(seconds: safe)
    }

    /// Builds a PDF annotation locator dictionary from a 0-based page index and normalized/page-space rect quadruples `[x, y, w, h]`.
    public static func pdfLocator(pageIndex: Int, rects: [[Double]]) -> [String: JSONValue] {
        let json = klReaderPdfLocatorJson(pageIndex: Int64(pageIndex), rects: rects)
        guard let data = json.data(using: .utf8),
              let dict = try? JSONDecoder().decode([String: JSONValue].self, from: data)
        else { return [:] }
        return dict
    }

    /// Extracts the 0-based PDF page index from an annotation locator, if present.
    /// Accepts canonical 0-based `page_index` as well as 1-based `page` emitted by external tools.
    public static func pdfPageIndex(from locator: [String: JSONValue]) -> Int? {
        klReaderPdfPageIndex(locatorJson: encodeLocatorJSON(locator)).map(Int.init)
    }

    /// Extracts saved PDF highlight rectangles `[x, y, w, h]` from an annotation locator.
    public static func pdfRects(from locator: [String: JSONValue]) -> [[Double]] {
        klReaderPdfRects(locatorJson: encodeLocatorJSON(locator))
    }

    /// Formats a clean prompt for asking a persona about a highlighted passage and optional margin note.
    public static func askPersonaPrompt(sourceTitle: String, quote: String, note: String?) -> String {
        klReaderAskPersonaPrompt(sourceTitle: sourceTitle, quote: quote, note: note)
    }
}
