import AppKit
import Observation
import SwiftUI
import Testing
import VesperCore
@testable import Vesper

@MainActor
@Observable
final class ChatSwitchTestModel {
    var chatId: String
    var session: API.ChatSession?

    init(chatId: String, session: API.ChatSession?) {
        self.chatId = chatId
        self.session = session
    }
}

@MainActor
@Suite("ChatTranscriptSwitch")
struct ChatTranscriptSwitchTests {
    private struct SwitchHost: View {
        let model: ChatSwitchTestModel
        let context: NativeScreenContext

        var body: some View {
            ChatTranscriptView(
                chatId: model.chatId,
                session: model.session,
                knownPersonaNames: ["Judy"],
                onSendReply: { _ in nil }
            )
            .environment(context)
            .environment(\.vesperTheme, ThemeTokens(mode: .dark))
        }
    }

    private func makeSession(id: String, state: API.ChatState, runId: String?, messageCount: Int) -> API.ChatSession {
        API.ChatSession(
            agent: API.AgentRef(colorIndex: 0, handle: "judy", id: "agent-1", name: "Judy"),
            archived: false,
            createdAt: "2026-11-29T00:00:00Z",
            currentRunId: runId,
            harness: .claudeCode,
            id: id,
            messageCount: messageCount,
            model: "claude-opus-4-6",
            revision: 1,
            state: state,
            title: "Chat \(id)",
            unread: 0,
            updatedAt: "2026-11-29T00:10:00Z"
        )
    }

    private func makeMessages(prefix: String, count: Int) -> [API.ChatMessage] {
        (1...count).map { idx in
            let isUser = idx % 2 == 1
            let body = isUser
                ? "Prompt \(prefix)-\(idx): check the layout and streaming state."
                : """
                Reply \(prefix)-\(idx) with enough multi-line markdown content that TextKit 2 computes a significantly taller height than a placeholder estimate.

                - First detail for message \(idx)
                - Second detail explaining how `ChatTranscriptView` sizes rows under `.defaultScrollAnchor(.bottom)`
                """
            return API.ChatMessage(
                bodyMd: body,
                createdAt: String(format: "2026-11-29T00:%02d:00Z", idx),
                id: "\(prefix)-msg-\(idx)",
                role: isUser ? .user : .assistant,
                runId: "run-\(prefix)",
                seq: idx
            )
        }
    }

    private func collectSubviews<T: NSView>(of type: T.Type, in root: NSView) -> [T] {
        var found: [T] = []
        if let match = root as? T {
            found.append(match)
        }
        for sub in root.subviews {
            found.append(contentsOf: collectSubviews(of: type, in: sub))
        }
        return found
    }

    private func pumpRunLoop(_ seconds: TimeInterval = 0.08) {
        RunLoop.main.run(until: Date().addingTimeInterval(seconds))
    }

    @Test("switching to an active running chat materializes the tail window with visible content instead of blanking")
    func switchingToActiveRunningChatMaterializesVisibleRows() throws {
        let store = QueryStore()
        let streams = ChatStreamStore(throttleInterval: .zero)

        let msgsA = makeMessages(prefix: "a", count: 20)
        let msgsB = makeMessages(prefix: "b", count: 30)
        let sessionA = makeSession(id: "chat-a", state: .idle, runId: "run-a", messageCount: msgsA.count)
        let sessionB = makeSession(id: "chat-b", state: .running, runId: "run-b", messageCount: msgsB.count)

        store.setData(sessionA, for: API.getChat(id: "chat-a"))
        store.setData(API.ListChatMessagesResponse(hasMore: false, messages: msgsA), for: API.listChatMessages(id: "chat-a", limit: 200))
        store.setData(sessionB, for: API.getChat(id: "chat-b"))
        store.setData(API.ListChatMessagesResponse(hasMore: false, messages: msgsB), for: API.listChatMessages(id: "chat-b", limit: 200))

        // Chat B is actively streaming when we switch to it.
        streams.handle(ServerEvent(
            type: "chat.delta",
            ids: ["chat-b"],
            chatDelta: ChatDeltaPayload(
                chatId: "chat-b",
                runId: "run-b",
                turnId: "turn-b-1",
                seq: 1,
                delta: "Streaming live reply chunk one.\n\n",
                reset: true
            )
        ))

        let route = NativeRouteMatch(screen: .chatDetail, path: "/chat/chat-a", params: ["id": "chat-a"], query: [:])
        let context = NativeScreenContext(match: route, store: store, chatStreams: streams) { _, _ in }
        let model = ChatSwitchTestModel(chatId: "chat-a", session: sessionA)

        let host = NSHostingView(rootView: SwitchHost(model: model, context: context))
        host.frame = NSRect(x: 0, y: 0, width: 820, height: 680)
        let window = NSWindow(
            contentRect: host.frame,
            styleMask: [.borderless],
            backing: .buffered,
            defer: false
        )
        window.isReleasedWhenClosed = false
        window.contentView = host
        host.layoutSubtreeIfNeeded()
        pumpRunLoop()

        // Switch to the active running persona chat and push more streamed text.
        model.chatId = "chat-b"
        model.session = sessionB
        host.layoutSubtreeIfNeeded()
        pumpRunLoop()

        for seq in 2...6 {
            streams.handle(ServerEvent(
                type: "chat.delta",
                ids: ["chat-b"],
                chatDelta: ChatDeltaPayload(
                    chatId: "chat-b",
                    runId: "run-b",
                    turnId: "turn-b-1",
                    seq: seq,
                    delta: "Additional streaming paragraph \(seq) with more prose to grow the live bubble height.\n\n",
                    reset: false
                )
            ))
            host.layoutSubtreeIfNeeded()
            pumpRunLoop(0.03)
        }

        let scrollView = try #require(collectSubviews(of: NSScrollView.self, in: host).first)
        let markdownViews = collectSubviews(of: MarkdownTextView.self, in: scrollView)

        // Tail-windowed VStack materializes all 30 windowed rows upfront (+1 for the live streaming bubble)
        // so `.defaultScrollAnchor(.bottom)` gets exact TextKit 2 heights on pass 1 and cannot blank out.
        #expect(markdownViews.count >= msgsB.count)

        let visibleRect = scrollView.contentView.bounds
        let visibleViews = markdownViews.filter { tv in
            let rectInClip = tv.convert(tv.bounds, to: scrollView.contentView)
            return rectInClip.height > 10 && rectInClip.intersects(visibleRect)
        }
        #expect(!visibleViews.isEmpty)
    }
}
