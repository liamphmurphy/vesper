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

extension ReaderAnnotation {
    public var highlightColor: ReaderHighlightColor {
        ReaderHighlightColor(rawValue: color.lowercased()) ?? .yellow
    }
}

extension CreateReaderAnnotationBody {
    public init(
        sourceKind: String, sourceId: String, sourceTitle: String = "", sourceUrl: String = "",
        quote: String = "", note: String = "", color: ReaderHighlightColor = .yellow, locator: [String: JSONValue] = [:]
    ) {
        self.init(
            sourceKind: sourceKind, sourceId: sourceId, sourceTitle: sourceTitle, sourceUrl: sourceUrl,
            quote: quote, note: note, color: color.rawValue, locator: locator
        )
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


// MARK: - API Request Builders (REST services ported to Rust `apiReader*` / `apiRetention*`)

public enum ReaderRetentionAPI {
    public static let readerInvalidation = QueryInvalidation(prefixes: [["reader"]])
    public static let retentionInvalidation = QueryInvalidation(prefixes: [["retention"]])

    // --- Annotations ---

    public static func listAnnotations(
        sourceKind: String? = nil, sourceId: String? = nil, query: String? = nil, limit: Int? = nil
    ) -> APIRequest<ReaderAnnotationListResponse> {
        .get("/reader/annotations", query: APIQuery.items(
            ("source_kind", sourceKind), ("source_id", sourceId), ("q", query), ("limit", limit)
        ))
    }

    public static func createAnnotation(_ body: CreateReaderAnnotationBody) -> APIRequest<ReaderAnnotation> {
        .post("/reader/annotations", body: .json(body))
    }

    public static func updateAnnotation(id: String, _ body: UpdateReaderAnnotationBody) -> APIRequest<ReaderAnnotation> {
        .patch("/reader/annotations/\(APIPath.escape(id))", template: "/reader/annotations/{id}", body: .json(body))
    }

    public static func deleteAnnotation(id: String) -> APIRequest<APIEmpty> {
        .delete("/reader/annotations/\(APIPath.escape(id))", template: "/reader/annotations/{id}", decode: .empty)
    }

    // --- Reading Progress ---

    public static func getProgress(sourceKind: String, sourceId: String) -> APIRequest<ReaderProgress> {
        .get("/reader/progress", query: APIQuery.items(("source_kind", sourceKind), ("source_id", sourceId)))
    }

    public static func upsertProgress(_ body: UpsertReaderProgressBody) -> APIRequest<ReaderProgress> {
        .put("/reader/progress", body: .json(body))
    }

    // --- Offline Article & Timed Video Transcript ---

    public static func getArticle(itemId: String? = nil, url: String? = nil) -> APIRequest<ReaderArticleView> {
        .get("/reader/article", query: APIQuery.items(("item_id", itemId), ("url", url)))
    }

    public static func getTranscript(
        itemId: String? = nil, url: String? = nil, lang: String? = nil
    ) -> APIRequest<ReaderTranscriptView> {
        .get("/reader/transcript", query: APIQuery.items(("item_id", itemId), ("url", url), ("lang", lang)))
    }

    // --- FSRS-5 Active Retention ---

    public static func listCards(
        deck: String? = nil, state: String? = nil, dueOnly: Bool? = nil,
        includeSuspended: Bool? = nil, query: String? = nil, limit: Int? = nil
    ) -> APIRequest<RetentionCardListResponse> {
        .get("/retention/cards", query: APIQuery.items(
            ("deck", deck), ("state", state), ("due_only", dueOnly),
            ("include_suspended", includeSuspended), ("q", query), ("limit", limit)
        ))
    }

    public static func createCard(_ body: CreateRetentionCardBody) -> APIRequest<RetentionCard> {
        .post("/retention/cards", body: .json(body))
    }

    public static func updateCard(id: String, _ body: UpdateRetentionCardBody) -> APIRequest<RetentionCard> {
        .patch("/retention/cards/\(APIPath.escape(id))", template: "/retention/cards/{id}", body: .json(body))
    }

    public static func deleteCard(id: String) -> APIRequest<APIEmpty> {
        .delete("/retention/cards/\(APIPath.escape(id))", template: "/retention/cards/{id}", decode: .empty)
    }

    public static func getQueue(deck: String? = nil, limit: Int? = nil) -> APIRequest<RetentionQueueResponse> {
        .get("/retention/queue", query: APIQuery.items(("deck", deck), ("limit", limit)))
    }

    public static func reviewCard(id: String, rating: RetentionRating, durationMs: Int) -> APIRequest<RetentionReviewResult> {
        .post("/retention/cards/\(APIPath.escape(id))/review", template: "/retention/cards/{id}/review",
              body: .json(ReviewRetentionCardBody(rating: rating, durationMs: durationMs)))
    }

    public static func seedCardsFromCourse(courseId: String) -> APIRequest<RetentionSeedCourseResult> {
        .post("/retention/cards/from-course/\(APIPath.escape(courseId))", template: "/retention/cards/from-course/{courseId}")
    }

    public static func createCardFromAnnotation(
        annotationId: String, front: String? = nil, back: String? = nil, deck: String? = nil
    ) -> APIRequest<RetentionCard> {
        .post("/retention/cards/from-annotation/\(APIPath.escape(annotationId))",
              template: "/retention/cards/from-annotation/{annotationId}",
              body: .json(CreateCardFromAnnotationBody(front: front, back: back, deck: deck)))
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
