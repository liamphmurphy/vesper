import Foundation
import VesperClient

/// A ```mockup fence: one version of a mockup a persona made in the chat (agentapi `MockupCard`, the
/// `card` create_mockup returns), drawn natively with Approve and Request changes.
public struct ChatMockupCard: Sendable, Equatable {
    public var artifactID: String
    public var versionID: String
    public var title: String

    public init(artifactID: String, versionID: String, title: String) {
        self.artifactID = artifactID
        self.versionID = versionID
        self.title = title
    }

    /// The card a fence body names, or nil when it isn't one: JSON with an `artifact_id` and a
    /// `version_id` that are UUIDs (a persona types the fence, so its ids go into API paths only
    /// once they're known to be ids). The title is optional.
    public static func parse(_ body: String) -> ChatMockupCard? {
        guard let card = emMockupParse(body: body) else { return nil }
        return ChatMockupCard(artifactID: card.artifactId, versionID: card.versionId, title: card.title)
    }

    /// Where the card's version stands, from the artifact's versions as (id, label, review state) and
    /// the current version's id.
    public static func standing(
        cardVersionID: String,
        currentVersionID: String,
        versions: [(id: String, label: String, review: String?)]
    ) -> Standing {
        let emVersions = versions.map { EmMockupVersion(id: $0.id, label: $0.label, review: $0.review) }
        switch emMockupStanding(cardVersionId: cardVersionID, currentVersionId: currentVersionID, versions: emVersions) {
        case .current(let label, let review):
            return .current(label: label, review: Review(review))
        case .superseded(let label, let currentLabel):
            return .superseded(label: label, currentLabel: currentLabel)
        case .missing:
            return .missing
        }
    }

    public enum Standing: Equatable, Sendable {
        /// The card's version is the mockup's current one, so it can be decided here.
        case current(label: String, review: Review)
        /// A newer version exists: the server only takes a review of the current one.
        case superseded(label: String, currentLabel: String)
        /// The version isn't one of the mockup's (a mistyped fence).
        case missing
    }

    public enum Review: Equatable, Sendable {
        case pending, approved, changesRequested

        init(state: String?) {
            switch state {
            case "approved": self = .approved
            case "changes_requested": self = .changesRequested
            default: self = .pending
            }
        }

        init(_ em: EmMockupReview) {
            switch em {
            case .pending: self = .pending
            case .approved: self = .approved
            case .changesRequested: self = .changesRequested
            }
        }

        var emValue: EmMockupReview {
            switch self {
            case .pending: .pending
            case .approved: .approved
            case .changesRequested: .changesRequested
            }
        }

        public var isDecided: Bool { self != .pending }

        /// The status pill: its text and its `TonePill` tone, as the review screen colours versions.
        public var pill: (label: String, tone: String) {
            let p = emMockupReviewPill(review: emValue)
            return (p.label, p.tone)
        }
    }

    /// Whether a decision can be sent: changes need a note saying what should change (the server
    /// refuses them without one), an approval doesn't.
    public static func canSend(changesRequested: Bool, note: String) -> Bool {
        emMockupCanSend(changesRequested: changesRequested, note: note)
    }
}
