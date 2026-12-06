import Foundation
import Testing
@testable import VesperCore

@Suite("Quick Talk Voice Triage Logic")
struct QuickTalkTriageLogicTests {
    @Test("parses Needs You queries, approvals, declines, reminders, and notes")
    func parsesCommands() {
        #expect(QuickTalkTriageLogic.parse("What's waiting on me?") == .listNeedsYou)
        #expect(QuickTalkTriageLogic.parse("any approvals") == .listNeedsYou)
        #expect(QuickTalkTriageLogic.parse("approve A14") == .approve(code: "A14"))
        #expect(QuickTalkTriageLogic.parse("approve") == .approve(code: nil))
        #expect(QuickTalkTriageLogic.parse("decline B07") == .decline(code: "B07"))
        #expect(QuickTalkTriageLogic.parse("reject") == .decline(code: nil))
        #expect(QuickTalkTriageLogic.parse("Remind me to rotate the APNs key") == .reminder(title: "rotate the APNs key"))
        #expect(QuickTalkTriageLogic.parse("Capture test the new rollback flow") == .captureNote(text: "test the new rollback flow"))
        #expect(QuickTalkTriageLogic.parse("Check the NixOS flake tonight") == .captureNote(text: "Check the NixOS flake tonight"))
        #expect(QuickTalkTriageLogic.parse("   ") == nil)
    }

    @Test("spokenSummary formats empty and pending Needs You queues cleanly")
    func spokenSummaryFormatting() throws {
        #expect(QuickTalkTriageLogic.spokenSummary(for: []).contains("Nothing is waiting on you"))

        let json = """
        [
          {"id":"approval:1","kind":"approval","needs_you":true,"title":"Push feat/demo","summary":"Push branch","href":"/chat/1","project":"","ticket_key":"","created_at":"2026-12-03T00:00:00Z","resolved":false,"read":false},
          {"id":"approval:cleared","kind":"approval","needs_you":true,"title":"Cleared item","summary":"Already cleared","href":"/chat/2","project":"","ticket_key":"","created_at":"2026-12-03T00:00:00Z","resolved":false,"read":true},
          {"id":"merged:2","kind":"merged","needs_you":false,"title":"PR merged","summary":"Done","href":"/tickets/1","project":"","ticket_key":"","created_at":"2026-12-03T00:00:00Z","resolved":false,"read":false}
        ]
        """
        let items = try JSONDecoder().decode([API.InboxItem].self, from: Data(json.utf8))
        let spoken = QuickTalkTriageLogic.spokenSummary(for: items)
        #expect(spoken.contains("1 item waiting on you"))
        #expect(spoken.contains("First: Push feat/demo"))
        #expect(!spoken.contains("Cleared item"))
        #expect(!spoken.contains("PR merged"))
    }
}
