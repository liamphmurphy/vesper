import Foundation
import VesperAPIRuntime

@main
enum WispTests {
    static let goalID = UUID()
    static let chatID = UUID()
    static let proposalID = UUID()
    static let personaID = UUID()

    static func main() throws {
        try feedRecords()
        try draftRequestAndRetry()
        try reviewAndRelease()
        try detailFallback()
        try watchReviewAndExpiry()
        print("Passed Wisp feed, draft retry, release and Watch protocol tests.")
    }

    static func feedRecords() throws {
        let data = Data("""
        {"wisps":[
          {"id":"\(goalID)","chat_id":"\(chatID)","title":"Daily build","status":"waiting_wake",
           "lifetime":"standing","last_summary":"Passed","last_verdict":"quiet","next_wake_at":"2026-12-20T13:00:00Z"},
          {"id":"\(UUID())","chat_id":"\(UUID())","title":"Check once","status":"done","lifetime":"bounded",
           "last_summary":null}
        ]}
        """.utf8)
        let rows = try WispAPI.list.decoding.decode(data).wisps
        precondition(WispAPI.list.path == "/api/v1/wisps")
        precondition(WispAPI.list.query == [.init(name: "include_finished", value: "true")])
        precondition(rows[0].lastSummary == "Passed" && rows[0].lastVerdict == "quiet")
        precondition(rows[0].statusLabel == "Watching" && rows[0].nextWakeAt == "2026-12-20T13:00:00Z")
        precondition(rows[1].isFinished && rows[1].lifetimeLabel == "One-shot" && rows[1].lastSummary == nil)
        precondition(rows[1].lastVerdict == nil && rows[1].nextWakeAt == nil)
    }

    static func draftRequestAndRetry() throws {
        let original = try WispDraftInput.make(prompt: " Check CI\n", personaID: personaID,
                                               timezone: "Europe/Dublin", retry: nil)
        let retry = try WispDraftInput.make(prompt: "Check CI", personaID: personaID,
                                            timezone: "America/New_York", retry: original)
        let once = try WispDraftInput.make(prompt: "Check CI", personaID: personaID,
                                           timezone: "UTC", retry: original, oneShot: true)
        precondition(once.oneShot && once.requestKey != original.requestKey)
        let edited = try WispDraftInput.make(prompt: "Check tests", personaID: personaID,
                                             timezone: "Europe/Dublin", retry: original)
        let otherPersona = try WispDraftInput.make(prompt: "Check CI", personaID: nil,
                                                   timezone: "Europe/Dublin", retry: original)
        precondition(original == retry)
        precondition(original.requestKey != edited.requestKey && original.requestKey != otherPersona.requestKey)
        let request = WispAPI.draft(original)
        precondition(request.method == "POST" && request.path == "/api/v1/wisps/draft")
        let (data, _) = try request.body!.encode()
        let body = try JSONDecoder().decode([String: JSONValue].self, from: data)
        precondition(Set(body.keys) == ["prompt", "persona_id", "request_key", "timezone", "one_shot"])
        precondition(body["one_shot"] == .bool(false))
        precondition(body["persona_id"] == .string(personaID.uuidString))
        precondition(body["prompt"] == .string("Check CI") && body["timezone"] == .string("Europe/Dublin"))
        precondition((try? WispDraftInput.make(prompt: "\n", personaID: nil, timezone: "UTC", retry: nil)) == nil)
        precondition(WispAPI.draftStatus(original.requestKey).method == "GET")
    }

    static func reviewAndRelease() throws {
        let data = Data("""
        {"proposals":[{
          "id":"\(proposalID)","chat_id":"\(chatID)","status":"pending",
          "draft_contract":{"title":"Check CI","original_prompt":"Inspect builds","lifetime":"standing",
            "surface":"wisp","notify_policy":{"text":"On failure"},"max_spend_usd":2,"budget_period":"week",
            "wake_sources":[{"kind":"trigger","trigger_kind":"pr_event","filter":{"event_type":"ci_failed"}}],
            "verifier":{"persona_id":"\(personaID)","model":"test-model","effort":"high"}}
        }]}
        """.utf8)
        let lookup = WispAPI.chatGoal(chatID)
        precondition(lookup.path == "/api/v1/chats/\(chatID.uuidString)/goal")
        let bundle = try lookup.decoding.decode(data)
        let reviewed = bundle.proposals[0]
        precondition(reviewed.policy == "On failure")
        let release = try WispAPI.release(reviewed)
        precondition(release.method == "POST" && release.path == "/api/v1/chats/\(chatID.uuidString)/goals")
        let (encoded, _) = try release.body!.encode()
        let body = try JSONDecoder().decode([String: JSONValue].self, from: encoded)
        precondition(body["proposal_id"] == .string(proposalID.uuidString))
        precondition(body["verifier_persona_id"] == .string(personaID.uuidString))
        precondition(body["notify_policy"] == reviewed.contract["notify_policy"])
        precondition(body["wake_sources"] == reviewed.contract["wake_sources"])
        precondition(body["auto_release"] == nil && body["original_prompt"] == .string("Inspect builds"))

        let accepted = WispProposal(id: proposalID, chatID: chatID, status: "accepted", contract: reviewed.contract)
        precondition((try? WispAPI.release(accepted)) == nil)
        let started = Wisp(id: goalID, chatID: chatID, title: reviewed.title, status: "running_worker",
                           lifetime: "standing", lastSummary: nil, lastVerdict: nil, nextWakeAt: nil)
        precondition(started.isChecking)
        precondition(WispAPI.ChatGoal(goal: started, proposals: [accepted]).hasAccepted(reviewed))
        precondition(!bundle.hasAccepted(reviewed))

        var unsafeContract = reviewed.contract
        unsafeContract["notify_policy"] = .string("")
        let incomplete = WispProposal(id: proposalID, chatID: chatID, status: "pending", contract: unsafeContract)
        precondition((try? WispAPI.release(incomplete)) == nil)
    }

    static func detailFallback() throws {
        let data = Data("""
        {"proposals":[],
         "iterations":[
            {"completed_at":"2026-12-19T10:00:00Z","wake_verdict":"quiet","verdict":{"summary":"Check passed"}},
            {"completed_at":"2026-12-19T11:00:00Z","rewound_at":"2026-12-19T12:00:00Z","wake_verdict":"blocked"},
            {"completed_at":null,"wake_verdict":""}
         ],
         "wake_sources":[{"enabled":true,"next_wake_at":"2026-12-20T10:00:00Z"}]}
        """.utf8)
        let detail = try WispAPI.chatGoal(chatID).decoding.decode(data)
        precondition(detail.latestCheck?.verdict?.summary == "Check passed")
        precondition(detail.latestCheck?.wakeVerdict == "quiet")
        precondition(detail.wakeSources?.first?.nextWakeAt == "2026-12-20T10:00:00Z")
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
