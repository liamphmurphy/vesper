import Foundation

/// The Watch's message protocol. The Background Tasks feed, draft and release rules are tested in
/// VesperCoreTests (`CompanionWispsTests`), against the server's own fixtures.
@main
enum WispTests {
    static func main() throws {
        try watchReviewAndExpiry()
        print("Passed Background Tasks Watch protocol tests.")
    }

    static func watchReviewAndExpiry() throws {
        let id = "approval:\(UUID())"
        let item = WispWatchDecision(id: id, title: "Review needed", summary: "Change one file", requestedBy: "Ada", createdAt: "2026-12-20T10:00:00Z")
        let handoff = try JSONEncoder().encode(WispWatchRequest.draft("Watch my builds"))
        guard case .draft("Watch my builds") = try JSONDecoder().decode(WispWatchRequest.self, from: handoff)
        else { preconditionFailure("Expected draft handoff") }
        let reply = try JSONDecoder().decode(WispWatchReply.self, from: Data(#"{"decisions":[]}"#.utf8))
        precondition(reply.draftOpened == nil)
        let request = WispWatchRequest.decide(item, .approve)
        let roundtrip = try JSONDecoder().decode(WispWatchRequest.self, from: JSONEncoder().encode(request))
        guard case .decide(let reviewed, .approve) = roundtrip else { preconditionFailure("Expected approval") }
        precondition(reviewed == item && reviewed.id == id)
        precondition(reviewed != WispWatchDecision(id: id, title: item.title, summary: "Change two files", requestedBy: "Ada", createdAt: item.createdAt))
        let now = Date(timeIntervalSince1970: 1_000)
        let status = WispWatchSnapshot(checking: 1, needsYou: 2, checkedAt: now)
        precondition(status.isCurrent(at: now) && !status.isCurrent(at: status.expiresAt))
        let data = try JSONEncoder().encode(status)
        let fields = try JSONSerialization.jsonObject(with: data) as! [String: Any]
        precondition(Set(fields.keys) == ["checking", "needsYou", "checkedAt"])
    }
}
