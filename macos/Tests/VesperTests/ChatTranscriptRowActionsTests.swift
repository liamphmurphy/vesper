import Testing
import VesperCore
@testable import Vesper

/// Message rows skip re-evaluation when their data is unchanged, so they can hold callbacks from
/// an older transcript pass. These pin that such callbacks still reach the host's newest closures.
@MainActor
@Suite("ChatTranscriptRowActions")
struct ChatTranscriptRowActionsTests {
    private func transcript(
        onSendReply: @escaping @MainActor (String) async -> String? = { _ in nil },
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

    @Test func callbackFromAnOlderPassReachesTheNewestHostClosure() async {
        let actions = ChatTranscriptRowActions()
        var sent: [String] = []
        actions.refresh(from: transcript(onSendReply: { sent.append("old:\($0)"); return nil }))
        let heldByRow = actions.sendReply
        actions.refresh(from: transcript(onSendReply: { sent.append("new:\($0)"); return nil }))
        #expect(await heldByRow("hi") == nil)
        #expect(sent == ["new:hi"])
    }

    /// An ask card marks itself answered only when the send succeeds, so the host's error must
    /// reach it, and a send with no host must fail rather than pass.
    @Test func sendReplyReportsTheHostsOutcome() async {
        let actions = ChatTranscriptRowActions()
        #expect(await actions.sendReply("early") != nil)
        actions.refresh(from: transcript(onSendReply: { _ in "Couldn't post" }))
        #expect(await actions.sendReply("hi") == "Couldn't post")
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
