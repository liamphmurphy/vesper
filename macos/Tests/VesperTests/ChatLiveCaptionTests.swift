import AppKit
import MapKit
import Observation
import SwiftUI
import Testing
import VesperCore
@testable import Vesper

@MainActor
@Observable
final class ChatLiveCaptionProbeModel {
    var confirmedOpening: String?
}

/// A running turn's streamed text across tool-call resets, rendered for real.
@MainActor
@Suite("ChatLiveCaption")
struct ChatLiveCaptionTests {
    private struct FramesKey: PreferenceKey {
        nonisolated(unsafe) static var defaultValue: [String: CGRect] = [:]
        static func reduce(value: inout [String: CGRect], nextValue: () -> [String: CGRect]) {
            value.merge(nextValue(), uniquingKeysWith: { _, new in new })
        }
    }

    /// The card's three text slots, each reporting its frame while it renders anything.
    private struct SlotsHost: View {
        let model: ChatLiveCaptionProbeModel
        let context: NativeScreenContext
        var suppressInlineMaps: Bool = false
        let onFrames: ([String: CGRect]) -> Void

        var body: some View {
            VStack(alignment: .leading, spacing: 8) {
                // `.distantFuture` makes streamed text count as already on screen, so it shows
                // whole instead of pacing in on a timer the test would have to wait out.
                ChatLiveOpeningSlot(chatId: "c1", runId: "r1", chatEnteredAt: .distantFuture, confirmedOpening: model.confirmedOpening, suppressInlineMaps: suppressInlineMaps, onTextGrowth: {})
                    .background(reporter("opening"))
                ChatLiveVoiceSlot(chatId: "c1", runId: "r1", chatEnteredAt: .distantFuture, confirmedOpening: model.confirmedOpening, eventNarration: nil, onTextGrowth: {})
                    .background(reporter("caption"))
                ChatLiveReplySlot(chatId: "c1", runId: "r1", chatEnteredAt: .distantFuture, confirmedOpening: model.confirmedOpening, suppressInlineMaps: suppressInlineMaps, onTextGrowth: {})
                    .background(reporter("reply"))
            }
            .frame(width: 520, alignment: .topLeading)
            .coordinateSpace(name: "slots")
            .environment(context)
            .environment(\.vesperTheme, ThemeTokens(mode: .dark))
            .onPreferenceChange(FramesKey.self, perform: onFrames)
        }

        private func reporter(_ id: String) -> some View {
            GeometryReader { geo in
                Color.clear.preference(key: FramesKey.self, value: [id: geo.frame(in: .named("slots"))])
            }
        }
    }

    private struct TranscriptHost: View {
        let session: API.ChatSession
        let context: NativeScreenContext
        var suppressInlineMaps: Bool = false

        var body: some View {
            ChatTranscriptView(
                chatId: "c1",
                session: session,
                knownPersonaNames: ["Judy"],
                suppressInlineMaps: suppressInlineMaps,
                onSendReply: { _ in nil }
            )
                .environment(context)
                .environment(\.vesperTheme, ThemeTokens(mode: .dark))
        }
    }

    private func delta(_ seq: Int, _ text: String, reset: Bool = false) -> ServerEvent {
        ServerEvent(
            type: "chat.delta",
            ids: ["c1"],
            chatDelta: ChatDeltaPayload(chatId: "c1", runId: "r1", turnId: "t1", seq: seq, delta: text, reset: reset)
        )
    }

    private func host<V: View>(_ view: V, width: CGFloat, height: CGFloat) async -> (NSHostingView<V>, NSWindow) {
        let host = NSHostingView(rootView: view)
        host.frame = NSRect(x: 0, y: 0, width: width, height: height)
        let window = NSWindow(contentRect: host.frame, styleMask: [.borderless], backing: .buffered, defer: false)
        window.isReleasedWhenClosed = false
        window.contentView = host
        await settle(host)
        return (host, window)
    }

    /// Lets SwiftUI and the streaming pacer catch up. Suspending (rather than spinning a nested
    /// run loop) matters: the pacer ticks on the main actor, which a nested run loop never yields.
    private func settle(_ view: NSView) async {
        view.layoutSubtreeIfNeeded()
        try? await Task.sleep(for: .milliseconds(300))
        view.layoutSubtreeIfNeeded()
    }

    /// Waits (up to 3s) for `condition`, settling between checks. Parallel UI suites share the
    /// main actor, so a fixed delay isn't enough for the pacer to finish under load.
    @discardableResult
    private func eventually(_ view: NSView, _ condition: () -> Bool) async -> Bool {
        for _ in 0..<30 {
            if condition() { return true }
            view.layoutSubtreeIfNeeded()
            try? await Task.sleep(for: .milliseconds(100))
        }
        return condition()
    }

    private func textViews(containing text: String, in root: NSView) -> [MarkdownTextView] {
        var found: [MarkdownTextView] = []
        if let tv = root as? MarkdownTextView, tv.string.contains(text) {
            found.append(tv)
        }
        for sub in root.subviews {
            found.append(contentsOf: textViews(containing: text, in: sub))
        }
        return found
    }

    private func mapViews(in root: NSView) -> [MKMapView] {
        var found: [MKMapView] = []
        if let mv = root as? MKMapView {
            found.append(mv)
        }
        for sub in root.subviews {
            found.append(contentsOf: mapViews(in: sub))
        }
        return found
    }

    private func sameFrame(_ a: CGRect?, _ b: CGRect?) -> Bool {
        guard let a, let b else { return false }
        return abs(a.minY - b.minY) < 0.5 && abs(a.height - b.height) < 0.5
    }

    // The reported bug: a mid-turn line streamed as a chat bubble under the working card, and the
    // tool call's reset unmounted it before its run event re-rendered it somewhere else.
    @Test("a tool call's reset leaves the line it closed on screen, in place")
    func resetKeepsTheLineInPlace() async throws {
        let store = QueryStore()
        let streams = ChatStreamStore(throttleInterval: .zero)
        let session = API.ChatSession(
            agent: API.AgentRef(colorIndex: 0, handle: "judy", id: "agent-1", name: "Judy"),
            archived: false,
            createdAt: "2026-11-30T00:00:00Z",
            currentRunId: "r1",
            harness: .claudeCode,
            id: "c1",
            messageCount: 1,
            model: "claude-opus-4-6",
            revision: 1,
            state: .running,
            title: "Live caption",
            unread: 0,
            updatedAt: "2026-11-30T00:00:01Z"
        )
        let ask = API.ChatMessage(bodyMd: "Why does the reply flicker?", createdAt: "2026-11-30T00:00:00Z", id: "m1", role: .user, seq: 1)
        store.setData(session, for: API.getChat(id: "c1"))
        store.setData(API.ListChatMessagesResponse(hasMore: false, messages: [ask]), for: API.listChatMessages(id: "c1", limit: 200))
        let route = NativeRouteMatch(screen: .chatDetail, path: "/chat/c1", params: ["id": "c1"], query: [:])
        let context = NativeScreenContext(match: route, store: store, chatStreams: streams) { _, _ in }
        let (view, window) = await host(TranscriptHost(session: session, context: context), width: 820, height: 680)
        defer { window.close() }

        let line = "Let me find where the working card lives."
        streams.handle(delta(1, "Let me find where ", reset: true))
        await settle(view)
        streams.handle(delta(2, "the working card lives."))
        await eventually(view) { !textViews(containing: line, in: view).isEmpty }
        await settle(view)
        let streaming = try #require(textViews(containing: line, in: view).first)
        let before = streaming.convert(streaming.bounds, to: nil)

        // Tool call starts: the clear frame arrives before its run event does.
        streams.handle(delta(3, "", reset: true))
        await settle(view)
        let settled = textViews(containing: line, in: view)
        #expect(settled.count == 1, "The line is still on screen, exactly once")
        let after = settled.first.map { $0.convert($0.bounds, to: nil) }
        #expect(sameFrame(before, after), "The line didn't move: \(before) → \(String(describing: after))")
    }

    @Test("a caption settles in place, and a line too long for it graduates under the card")
    func captionSettlesAndLongLineGraduates() async {
        let streams = ChatStreamStore(throttleInterval: .zero)
        let route = NativeRouteMatch(screen: .chatDetail, path: "/chat/c1", params: ["id": "c1"], query: [:])
        let context = NativeScreenContext(match: route, store: QueryStore(), chatStreams: streams) { _, _ in }
        let model = ChatLiveCaptionProbeModel()
        var frames: [String: CGRect] = [:]
        let (view, window) = await host(SlotsHost(model: model, context: context) { frames = $0 }, width: 520, height: 600)
        defer { window.close() }

        let opening = "Let me find where the working card lives."
        streams.handle(delta(1, opening, reset: true))
        await eventually(view) { frames["opening"] != nil }
        await settle(view)
        #expect(frames["opening"] != nil)
        #expect(frames["caption"] == nil)
        let openingStreaming = frames["opening"]

        streams.handle(delta(2, "", reset: true))
        model.confirmedOpening = opening
        streams.handle(delta(3, "Surprise: the runner resets the stream on every tool call.", reset: true))
        await eventually(view) { frames["caption"] != nil }
        await settle(view)
        #expect(sameFrame(frames["opening"], openingStreaming), "The opening line stays put")
        let captionStreaming = frames["caption"]
        #expect(captionStreaming != nil)
        #expect(frames["reply"] == nil, "A short line streams in the caption, not as a reply")

        streams.handle(delta(4, "", reset: true))
        await settle(view)
        #expect(sameFrame(frames["caption"], captionStreaming), "The caption settles where it streamed")

        let long = "Found it. Every sentence I say mid-turn streams into a full chat bubble under the card, and when my next tool call starts the runner sends a reset that unmounts it. That is the flicker you saw."
        streams.handle(delta(5, long, reset: true))
        await eventually(view) { frames["reply"] != nil }
        await settle(view)
        #expect(frames["reply"] != nil, "A line past the caption limit renders under the card")
        #expect(sameFrame(frames["caption"], captionStreaming), "The previous caption stays while the reply streams")
        let replyStreaming = frames["reply"]

        streams.handle(delta(6, "", reset: true))
        await settle(view)
        #expect(sameFrame(frames["reply"], replyStreaming), "The graduated line stays under the card through its reset")
    }

    @Test("streaming a rich chart fence never flashes raw JSON while open or after closing mid-stream")
    func streamingRichChartRendersPlaceholderThenNativeCardWithoutRawJSON() async {
        let streams = ChatStreamStore(throttleInterval: .zero)
        let route = NativeRouteMatch(screen: .chatDetail, path: "/chat/c1", params: ["id": "c1"], query: [:])
        let context = NativeScreenContext(match: route, store: QueryStore(), chatStreams: streams) { _, _ in }
        let model = ChatLiveCaptionProbeModel()
        var frames: [String: CGRect] = [:]
        let (view, window) = await host(SlotsHost(model: model, context: context) { frames = $0 }, width: 520, height: 640)
        defer { window.close() }

        // 1. Stream prose + incomplete rich chart JSON (unclosed fence).
        let openChart = """
        Here is quarterly revenue:

        ```chart
        {"type":"bar","title":"Q4 Revenue","categories":["Oct","Nov","Dec"],"series":[{"name":"ARR","values":[12,15
        """
        streams.handle(delta(1, openChart, reset: true))
        await eventually(view) { (frames["opening"]?.height ?? 0) >= 200 }
        await settle(view)

        #expect(textViews(containing: "Here is quarterly revenue:", in: view).count == 1)
        #expect(textViews(containing: "\"categories\"", in: view).isEmpty, "Unclosed chart JSON must never render in MarkdownTextView")
        #expect((frames["opening"]?.height ?? 0) >= 200, "Blueprint placeholder should reserve visual height upfront")

        // 2. Close the chart fence and keep streaming trailing prose in the same live turn.
        streams.handle(delta(2, ",19]}]}\n```\n\nRevenue climbed every month.", reset: false))
        await eventually(view) { !textViews(containing: "Revenue climbed every month.", in: view).isEmpty }
        await settle(view)

        #expect(textViews(containing: "Revenue climbed every month.", in: view).count == 1)
        #expect(textViews(containing: "\"categories\"", in: view).isEmpty, "Closed chart block must render natively mid-stream, never as raw JSON")
    }

    @Test("suppressInlineMaps omits map placeholder while streaming and inline map card after closing")
    func streamingMapFenceSuppressedInMapsApp() async {
        let streams = ChatStreamStore(throttleInterval: .zero)
        let route = NativeRouteMatch(screen: .maps, path: "/maps", params: [:], query: [:])
        let context = NativeScreenContext(match: route, store: QueryStore(), chatStreams: streams) { _, _ in }
        let model = ChatLiveCaptionProbeModel()
        var frames: [String: CGRect] = [:]
        let (view, window) = await host(
            SlotsHost(model: model, context: context, suppressInlineMaps: true) { frames = $0 },
            width: 360,
            height: 640
        )
        defer { window.close() }

        let openMap = """
        Here is your route to coffee:

        ```map
        {"title":"Coffee Run","pins":[{"label":"Home","lat":45.52,"lon":-122.68
        """
        streams.handle(delta(1, openMap, reset: true))
        await eventually(view) { !textViews(containing: "Here is your route to coffee:", in: view).isEmpty }
        await settle(view)

        #expect(textViews(containing: "Here is your route to coffee:", in: view).count == 1)
        #expect(textViews(containing: "Coffee Run", in: view).isEmpty)
        #expect((frames["opening"]?.height ?? 0) < 120, "Map blueprint placeholder must not render when inline maps are suppressed")

        streams.handle(delta(2, "}],\"routes\":[{\"label\":\"Drive\",\"points\":[[45.52,-122.68],[45.53,-122.67]]}]}\n```\n\nAbout 8 minutes by car.", reset: false))
        await eventually(view) { !textViews(containing: "About 8 minutes by car.", in: view).isEmpty }
        await settle(view)

        #expect(textViews(containing: "About 8 minutes by car.", in: view).count == 1)
        #expect(textViews(containing: "Coffee Run", in: view).isEmpty)
        #expect((frames["opening"]?.height ?? 0) < 150, "Inline map card must not render in the Maps docked chat")
    }

    @Test("ChatTranscriptView omits inline map cards when suppressInlineMaps is enabled")
    func transcriptSuppressesInlineMapCardForMapsHost() async {
        let store = QueryStore()
        let streams = ChatStreamStore(throttleInterval: .zero)
        let session = API.ChatSession(
            agent: API.AgentRef(colorIndex: 0, handle: "judy", id: "agent-1", name: "Judy"),
            archived: false,
            createdAt: "2026-12-05T10:00:00Z",
            currentRunId: nil,
            harness: .claudeCode,
            id: "c1",
            messageCount: 2,
            model: "claude-opus-4-6",
            revision: 2,
            state: .idle,
            title: "Map & Places",
            unread: 0,
            updatedAt: "2026-12-05T10:00:05Z"
        )
        let ask = API.ChatMessage(bodyMd: "Route me from Home to Coffee.", createdAt: "2026-12-05T10:00:00Z", id: "m1", role: .user, seq: 1)
        let replyBody = """
        Here is your morning coffee route.

        ```map
        {"title":"Coffee Route","pins":[{"label":"Home","lat":45.52,"lon":-122.68},{"label":"Heart Coffee","lat":45.53,"lon":-122.67}],"routes":[{"label":"Drive","points":[[45.52,-122.68],[45.53,-122.67]]}]}
        ```
        """
        let reply = API.ChatMessage(bodyMd: replyBody, createdAt: "2026-12-05T10:00:05Z", id: "m2", role: .assistant, seq: 2)
        store.setData(session, for: API.getChat(id: "c1"))
        store.setData(API.ListChatMessagesResponse(hasMore: false, messages: [ask, reply]), for: API.listChatMessages(id: "c1", limit: 200))

        // Regular Chat still renders the inline MKMapView card.
        let chatContext = NativeScreenContext(
            match: NativeRouteMatch(screen: .chatDetail, path: "/chat/c1", params: ["id": "c1"], query: [:]),
            store: store,
            chatStreams: streams
        ) { _, _ in }
        let (chatView, chatWindow) = await host(
            TranscriptHost(session: session, context: chatContext, suppressInlineMaps: false),
            width: 520,
            height: 640
        )
        defer { chatWindow.close() }
        await eventually(chatView) { !mapViews(in: chatView).isEmpty }
        #expect(!mapViews(in: chatView).isEmpty, "Regular chat should still render inline ChatMapCardView")

        // Map & Places docked chat omits the inline MKMapView card while keeping the prose.
        let mapsContext = NativeScreenContext(
            match: NativeRouteMatch(screen: .maps, path: "/maps", params: [:], query: [:]),
            store: store,
            chatStreams: streams
        ) { _, _ in }
        let (mapsView, mapsWindow) = await host(
            TranscriptHost(session: session, context: mapsContext, suppressInlineMaps: true),
            width: 360,
            height: 640
        )
        defer { mapsWindow.close() }
        await eventually(mapsView) { !textViews(containing: "Here is your morning coffee route.", in: mapsView).isEmpty }
        await settle(mapsView)
        #expect(textViews(containing: "Here is your morning coffee route.", in: mapsView).count == 1)
        #expect(mapViews(in: mapsView).isEmpty, "Maps docked chat must not render duplicate inline MKMapView cards")
    }
}
