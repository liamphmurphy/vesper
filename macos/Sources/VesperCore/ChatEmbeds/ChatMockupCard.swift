import Foundation
import VesperClient

/// A ```mockup fence: one version of a mockup a persona made in the chat (agentapi `MockupCard`, the
/// `card` create_mockup returns), drawn natively with Approve and Request changes.
public typealias ChatMockupCard = EmMockupCard

extension ChatMockupCard {
    public typealias Standing = EmMockupStanding
    public typealias Review = EmMockupReview

    public var artifactID: String {
        get { artifactId }
        set { artifactId = newValue }
    }

    public var versionID: String {
        get { versionId }
        set { versionId = newValue }
    }

    public init(artifactID: String, versionID: String, title: String) {
        self.init(artifactId: artifactID, versionId: versionID, title: title)
    }

    /// Where the card's version stands, from the artifact's versions as (id, label, review state) and
    /// the current version's id.
    public static func standing(
        cardVersionID: String,
        currentVersionID: String,
        versions: [(id: String, label: String, review: String?)]
    ) -> Standing {
        emMockupStanding(
            cardVersionId: cardVersionID,
            currentVersionId: currentVersionID,
            versions: versions.map { EmMockupVersion(id: $0.id, label: $0.label, review: $0.review) }
        )
    }
}

extension EmMockupReview {
    init(state: String?) {
        switch state {
        case "approved": self = .approved
        case "changes_requested": self = .changesRequested
        default: self = .pending
        }
    }

    public var isDecided: Bool { self != .pending }

    /// The status pill: its text and its `TonePill` tone, as the review screen colours versions.
    public var pill: (label: String, tone: String) {
        let p = emMockupReviewPill(review: self)
        return (p.label, p.tone)
    }
}
