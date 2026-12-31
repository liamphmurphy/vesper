import Foundation
import Testing
import VesperCore

struct WispDecisionTests {
    @Test("The Watch and phone only show open decisions from Background Task chats")
    func routesOnlyWispChatDecisions() {
        let chat = UUID()
        func decision(_ href: String, resolved: Bool = false) -> InboxItem {
            InboxItem(id: "approval:\(UUID())", kind: "approval", title: "Review",
                      href: href, resolved: resolved, needsYou: true)
        }
        let href = "/chat/\(chat.uuidString.lowercased())"
        let current = decision(href)
        let inbox = [decision("/chat/\(UUID())"), decision("/run/\(chat)"),
                     decision(href, resolved: true), decision("https://example.org\(href)"), current]
        #expect(CompanionNeedsYouLogic.wispDecisions(inbox, chatIDs: [chat]) == [current])
        #expect(CompanionNeedsYouLogic.wispDecisions(inbox, chatIDs: []).isEmpty)
    }
}
