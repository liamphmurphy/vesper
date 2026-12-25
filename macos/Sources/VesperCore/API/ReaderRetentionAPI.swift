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
    // --- Annotations ---

    // --- Reading Progress ---

    // --- Offline Article & Timed Video Transcript ---

    // --- FSRS-5 Active Retention ---

    public static func getQueue(deck: String? = nil, limit: Int? = nil) -> APIRequest<RetentionQueueResponse> {
        .get("/retention/queue", query: APIQuery.items(("deck", deck), ("limit", limit)))
    }

    public static func reviewCard(id: String, rating: RetentionRating, durationMs: Int) -> APIRequest<RetentionReviewResult> {
        .post("/retention/cards/\(APIPath.escape(id))/review", template: "/retention/cards/{id}/review",
              body: .json(ReviewRetentionCardBody(rating: rating, durationMs: durationMs)))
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
}
