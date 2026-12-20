import Foundation

struct WispWatchSnapshot: Codable, Equatable, Sendable {
    static let suite = "group.com.liamphmurphy.vesper.companion.watch"
    static let contextKey = "wispStatus"
    static let widgetKind = "VesperWisps"
    static let freshness: TimeInterval = 15 * 60

    let checking: Int
    let needsYou: Int
    let checkedAt: Date

    var expiresAt: Date { checkedAt.addingTimeInterval(Self.freshness) }
    func isCurrent(at date: Date) -> Bool { date < expiresAt }

    static func read() -> Self? {
        guard let data = UserDefaults(suiteName: suite)?.data(forKey: contextKey) else { return nil }
        return try? JSONDecoder().decode(Self.self, from: data)
    }
}

enum WispWatchAction: String, Codable, Sendable {
    case approve, decline
}

struct WispWatchDecision: Codable, Equatable, Identifiable, Sendable {
    let id: String
    let title: String
    let summary: String
    let requestedBy: String?
    let createdAt: String
}

enum WispWatchRequest: Codable, Sendable {
    case review
    case draft(String)
    case decide(WispWatchDecision, WispWatchAction)
}

struct WispWatchReply: Codable, Sendable {
    var decisions: [WispWatchDecision] = []
    var status: WispWatchSnapshot?
    var draftOpened: Bool?
    var error: String?
}
