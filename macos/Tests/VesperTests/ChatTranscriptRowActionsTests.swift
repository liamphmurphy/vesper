import Testing
import VesperCore
@testable import Vesper

/// Message rows skip re-evaluation when their data is unchanged, so they can hold callbacks from
/// an older transcript pass. These pin that such callbacks still reach the host's newest closures.
@MainActor
@Suite("ChatTranscriptRowActions")
struct ChatTranscriptRowActionsTests {
    private func transcript(
        onSendReply: @escaping @MainActor (String) -> Void = { _ in },
        onQuoteMessage: (@MainActor (String, String?) -> Void)? = nil,
        onEditLastUserMessage: (@MainActor (String) async -> String?)? = nil
    ) -> ChatTranscriptView {
        ChatTranscriptView(
            chatId: "c1",
            session: nil,
            knownPersonaNames: [],
            onSendReply: onSendReply,
            onQuoteMessage: onQuoteMessage,
            onEditLastUserMessage: onEditLastUserMessage
        )
    }

    @Test func callbackFromAnOlderPassReachesTheNewestHostClosure() {
        let actions = ChatTranscriptRowActions()
        var sent: [String] = []
        actions.refresh(from: transcript(onSendReply: { sent.append("old:\($0)") }))
        let heldByRow = actions.sendReply
        actions.refresh(from: transcript(onSendReply: { sent.append("new:\($0)") }))
        heldByRow("hi")
        #expect(sent == ["new:hi"])
    }

    @Test func optionalCallbacksFollowTheHost() async {
        let actions = ChatTranscriptRowActions()
        actions.refresh(from: transcript())
        #expect(actions.quoteMessage == nil)
        #expect(actions.present.isEmpty)

        var quoted: String?
        actions.refresh(from: transcript(
            onQuoteMessage: { body, _ in quoted = body },
            onEditLastUserMessage: { body in "edited \(body)" }
        ))
        #expect(actions.present == [.quoteMessage, .editLastUserMessage])
        actions.quoteMessage?("q", nil)
        #expect(quoted == "q")
        #expect(await actions.editLastUserMessage?("x") == "edited x")
    }
}
