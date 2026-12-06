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

@MainActor
@Observable
final class ChatTranscriptProbeModel {
    var session: API.ChatSession
    init(session: API.ChatSession) {
        self.session = session
    }
}

/// A running turn's streamed text across tool-call resets, bottom diorama morphs, and turn-end
/// handoffs, rendered for real in AppKit.
@MainActor
@Suite("ChatLiveCaption")
struct ChatLiveCaptionTests {
    private struct FramesKey: PreferenceKey {
        nonisolated(unsafe) static var defaultValue: [String: CGRect] = [:]
        static func reduce(value: inout [String: CGRect], nextValue: () -> [String: CGRect]) {
            value.merge(nextValue(), uniquingKeysWith: { _, new in new })
        }
    }

    /// The unified 3B streaming canvas reporting its frame while it renders anything.
    private struct CanvasHost: View {
        let model: ChatLiveCaptionProbeModel
        let context: NativeScreenContext
        var suppressInlineMaps: Bool = false
        var theme = ThemeTokens(mode: .dark)
        let onFrames: ([String: CGRect]) -> Void

        var body: some View {
            VStack(alignment: .leading, spacing: 8) {
                // `.distantFuture` makes streamed text count as already on screen, so it shows
                // whole instead of pacing in on a timer the test would have to wait out.
                ChatLiveStreamCanvasView(
                    chatId: "c1",
                    runId: "r1",
                    chatEnteredAt: .distantFuture,
                    confirmedOpening: model.confirmedOpening,
                    suppressInlineMaps: suppressInlineMaps,
                    onTextGrowth: {}
                )
                .background(reporter("canvas"))
                Spacer(minLength: 0)
            }
            .frame(width: 520, height: 600, alignment: .topLeading)
            .coordinateSpace(name: "canvas-host")
            .environment(context)
            .environment(\.vesperTheme, theme)
            .onPreferenceChange(FramesKey.self, perform: onFrames)
        }

        private func reporter(_ id: String) -> some View {
            GeometryReader { geo in
                Color.clear.preference(key: FramesKey.self, value: [id: geo.frame(in: .named("canvas-host"))])
            }
        }
    }

    /// Top-pinned live activity card host so expanding/compacting the bottom diorama reports its
    /// exact frame change while verifying streamed prose above moves 0 pt.
    private struct LiveCardHost: View {
        let context: NativeScreenContext
        let onFrames: ([String: CGRect]) -> Void

        var body: some View {
            VStack(alignment: .leading, spacing: 0) {
                ChatLiveActivityCardView(
                    chatId: "c1",
                    runId: "r1",
                    since: "2026-11-30T00:00:00Z",
                    waitingForMessages: false,
                    speaker: API.PersonaSummary(color: "#8b5cf6", id: "p1", name: "Judy"),
                    fallbackSpeakerName: "Judy",
                    chatEnteredAt: .distantFuture
                )
                .background(
                    GeometryReader { geo in
                        Color.clear.preference(key: FramesKey.self, value: ["card": geo.frame(in: .named("live-card-host"))])
                    }
                )
                Spacer(minLength: 0)
            }
            .frame(width: 680, height: 600, alignment: .topLeading)
            .coordinateSpace(name: "live-card-host")
            .environment(context)
            .environment(\.vesperTheme, ThemeTokens(mode: .dark))
            .onPreferenceChange(FramesKey.self, perform: onFrames)
        }
    }

    private struct TranscriptHost: View {
        let model: ChatTranscriptProbeModel
        let context: NativeScreenContext
        var suppressInlineMaps: Bool = false
        var theme = ThemeTokens(mode: .dark)

        var body: some View {
            ChatTranscriptView(
                chatId: "c1",
                session: model.session,
                knownPersonaNames: ["Judy"],
                suppressInlineMaps: suppressInlineMaps,
                onSendReply: { _ in nil }
            )
                .environment(context)
                .environment(\.vesperTheme, theme)
        }
    }

    private func delta(_ seq: Int, _ text: String, reset: Bool = false, done: Bool = false) -> ServerEvent {
        ServerEvent(
            type: "chat.delta",
            ids: ["c1"],
            chatDelta: ChatDeltaPayload(chatId: "c1", runId: "r1", turnId: "t1", seq: seq, delta: text, reset: reset, done: done)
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

    private func makeSession(state: API.ChatState, messageCount: Int) -> API.ChatSession {
        API.ChatSession(
            agent: API.AgentRef(colorIndex: 0, handle: "judy", id: "agent-1", name: "Judy"),
            archived: false,
            createdAt: "2026-11-30T00:00:00Z",
            currentRunId: "r1",
            harness: .claudeCode,
            id: "c1",
            messageCount: messageCount,
            model: "claude-opus-4-6",
            revision: 1,
            state: state,
            title: "Live caption",
            unread: 0,
            updatedAt: "2026-11-30T00:00:01Z"
        )
    }

    // The reported bug: a mid-turn line streamed as a chat bubble under the working card, and the
    // tool call's reset unmounted it before its run event re-rendered it somewhere else.
    @Test("a tool call's reset leaves the line it closed on screen, in place")
    func resetKeepsTheLineInPlace() async throws {
        let store = QueryStore()
        let streams = ChatStreamStore(throttleInterval: .zero)
        let session = makeSession(state: .running, messageCount: 1)
        let ask = API.ChatMessage(bodyMd: "Why does the reply flicker?", createdAt: "2026-11-30T00:00:00Z", id: "m1", role: .user, seq: 1)
        store.setData(session, for: API.getChat(id: "c1"))
        store.setData(API.ListChatMessagesResponse(hasMore: false, messages: [ask]), for: API.listChatMessages(id: "c1", limit: 200))
        let route = NativeRouteMatch(screen: .chatDetail, path: "/chat/c1", params: ["id": "c1"], query: [:])
        let context = NativeScreenContext(match: route, store: store, chatStreams: streams) { _, _ in }
        let model = ChatTranscriptProbeModel(session: session)
        let (view, window) = await host(TranscriptHost(model: model, context: context), width: 820, height: 680)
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

    @Test("unified canvas keeps opening, short, and long post-tool segments in one column without teleporting")
    func unifiedCanvasKeepsShortAndLongSegmentsInPlace() async throws {
        let streams = ChatStreamStore(throttleInterval: .zero)
        let route = NativeRouteMatch(screen: .chatDetail, path: "/chat/c1", params: ["id": "c1"], query: [:])
        let context = NativeScreenContext(match: route, store: QueryStore(), chatStreams: streams) { _, _ in }
        let model = ChatLiveCaptionProbeModel()
        var frames: [String: CGRect] = [:]
        let (view, window) = await host(CanvasHost(model: model, context: context) { frames = $0 }, width: 520, height: 600)
        defer { window.close() }

        let opening = "Let me find where the working card lives."
        streams.handle(delta(1, opening, reset: true))
        await eventually(view) { !textViews(containing: opening, in: view).isEmpty }
        await settle(view)
        let openingBefore = try #require(textViews(containing: opening, in: view).first).convert(
            try #require(textViews(containing: opening, in: view).first).bounds,
            to: nil
        )

        // Reset + confirmedOpening from run events must not duplicate or shift the opening block.
        streams.handle(delta(2, "", reset: true))
        model.confirmedOpening = opening
        // A tagged note shows its tag as a pill, so only the words after it are text.
        let shortUpdate = "the runner resets the stream on every tool call."
        streams.handle(delta(3, "Surprise: \(shortUpdate)", reset: true))
        await eventually(view) { !textViews(containing: shortUpdate, in: view).isEmpty }
        await settle(view)
        #expect(textViews(containing: opening, in: view).count == 1, "Opening line is never duplicated")
        let openingAfterShort = try #require(textViews(containing: opening, in: view).first)
        #expect(sameFrame(openingBefore, openingAfterShort.convert(openingAfterShort.bounds, to: nil)))

        let shortBefore = try #require(textViews(containing: shortUpdate, in: view).first)
        let shortBeforeFrame = shortBefore.convert(shortBefore.bounds, to: nil)
        #expect(frames["canvas"] != nil)

        // Reset settles the short line in place — no caption-card trap.
        streams.handle(delta(4, "", reset: true))
        await settle(view)
        let shortAfterReset = try #require(textViews(containing: shortUpdate, in: view).first)
        #expect(sameFrame(shortBeforeFrame, shortAfterReset.convert(shortAfterReset.bounds, to: nil)))

        // A long post-tool reply streams directly underneath in the exact same canvas.
        let longReply = "Found it. Every sentence I say mid-turn now streams in one persistent column above the bottom diorama, so short lines never hide inside the card and long lines never teleport or replay."
        streams.handle(delta(5, longReply, reset: true))
        await eventually(view) { !textViews(containing: longReply, in: view).isEmpty }
        await settle(view)
        let longBefore = try #require(textViews(containing: longReply, in: view).first)
        let longBeforeFrame = longBefore.convert(longBefore.bounds, to: nil)

        streams.handle(delta(6, "", reset: true))
        await settle(view)
        let longAfterReset = try #require(textViews(containing: longReply, in: view).first)
        #expect(sameFrame(longBeforeFrame, longAfterReset.convert(longAfterReset.bounds, to: nil)))
    }

    @Test("work notes stream in quiet ink and the reply in full ink, in one text column")
    func workNotesAndReplyShareAColumnInDifferentInk() async throws {
        let streams = ChatStreamStore(throttleInterval: .zero)
        let route = NativeRouteMatch(screen: .chatDetail, path: "/chat/c1", params: ["id": "c1"], query: [:])
        let context = NativeScreenContext(match: route, store: QueryStore(), chatStreams: streams) { _, _ in }
        let model = ChatLiveCaptionProbeModel()
        // The app always sends its palette; without it every token falls back to `labelColor`.
        let theme = ThemeTokens(mode: .dark, colors: ["text": "#EEEDF3", "text-secondary": "#A4A1B3"])
        let (view, window) = await host(CanvasHost(model: model, context: context, theme: theme) { _ in }, width: 520, height: 600)
        defer { window.close() }

        let note = "On it, let me reproduce the flake before touching anything."
        streams.handle(delta(1, note, reset: true))
        await eventually(view) { !textViews(containing: note, in: view).isEmpty }
        await settle(view)
        let noteView = try #require(textViews(containing: note, in: view).first)
        let noteInk = try #require(ink(of: noteView))

        // A tool call closes the note, then the answer streams long enough to read as the reply.
        streams.handle(delta(2, "", reset: true))
        let reply = "The flake is a shared temp dir: two parallel tests write the same archive path, and whichever one finishes first deletes it before the other reads it back. The fix is a t.TempDir() per test."
        streams.handle(delta(3, reply, reset: true))
        await eventually(view) { !textViews(containing: reply, in: view).isEmpty }
        await settle(view)
        let replyView = try #require(textViews(containing: reply, in: view).first)
        let replyInk = try #require(ink(of: replyView))

        #expect(noteInk != replyInk, "A work note doesn't read as the answer")
        let noteFrame = noteView.convert(noteView.bounds, to: nil)
        let replyFrame = replyView.convert(replyView.bounds, to: nil)
        #expect(abs(noteFrame.minX - replyFrame.minX) < 0.5, "Notes and the reply share one text column")
        #expect(textViews(containing: note, in: view).first.flatMap(ink(of:)) == noteInk, "The note kept its ink")
    }

    private func ink(of textView: MarkdownTextView) -> NSColor? {
        guard let storage = textView.textStorage, storage.length > 0 else { return nil }
        return storage.attribute(.foregroundColor, at: 0, effectiveRange: nil) as? NSColor
    }

    @Test("expanding the bottom diorama mid-reply causes 0 pt vertical drift on streamed prose above")
    func bottomDioramaExpansionCausesZeroVerticalDriftOnProse() async throws {
        let streams = ChatStreamStore(throttleInterval: .zero)
        let route = NativeRouteMatch(screen: .chatDetail, path: "/chat/c1", params: ["id": "c1"], query: [:])
        let context = NativeScreenContext(match: route, store: QueryStore(), chatStreams: streams) { _, _ in }
        var frames: [String: CGRect] = [:]
        let (view, window) = await host(LiveCardHost(context: context) { frames = $0 }, width: 680, height: 600)
        defer { window.close() }

        // Start calmly drafting substantive prose (>=160 chars): bottom diorama compacts to the
        // 38pt ribbon below the text even without an explicit `writing_reply` lifecycle event.
        let prose = "I traced the streaming flicker to the working card changing height above the text and trapping short post-tool replies inside its 170-character caption slot while the turn finished."
        streams.handle(delta(1, prose, reset: true))
        await eventually(view) { !textViews(containing: prose, in: view).isEmpty && frames["card"] != nil }
        await settle(view)

        let proseBeforeView = try #require(textViews(containing: prose, in: view).first)
        let proseBefore = proseBeforeView.convert(proseBeforeView.bounds, to: nil)
        let cardHeightCompact = try #require(frames["card"]?.height)

        // Fire a live tool call mid-reply: bottom diorama expands underneath to the full cockpit + step row.
        streams.handle(ServerEvent(
            type: "run.event",
            ids: ["r1"],
            runEvent: RunEventPushPayload(
                runId: "r1",
                chatId: "c1",
                eventType: "tool_call",
                at: "2026-11-30T00:00:05Z",
                payload: ["id": .string("call-1"), "tool": .string("Read"), "path": .string("ChatTranscriptView.swift")]
            )
        ))
        await eventually(view) { (frames["card"]?.height ?? 0) > cardHeightCompact + 20 }
        await settle(view)

        let cardHeightExpanded = try #require(frames["card"]?.height)
        #expect(cardHeightExpanded > cardHeightCompact + 20, "Bottom diorama should expand underneath (\(cardHeightCompact) → \(cardHeightExpanded))")

        let proseAfterView = try #require(textViews(containing: prose, in: view).first)
        let proseAfter = proseAfterView.convert(proseAfterView.bounds, to: nil)
        #expect(sameFrame(proseBefore, proseAfter), "Streamed prose above must not shift vertically: \(proseBefore) → \(proseAfter)")
    }

    @Test("turn-end getChat-before-listChatMessages race keeps streamed reply mounted until persisted row arrives")
    func turnEndRaceKeepsStreamedTextVisibleUntilPersistedReplyLands() async throws {
        let store = QueryStore()
        let streams = ChatStreamStore(throttleInterval: .zero)
        let runningSession = makeSession(state: .running, messageCount: 1)
        let ask = API.ChatMessage(bodyMd: "Quick check?", createdAt: "2026-11-30T00:00:00Z", id: "m1", role: .user, seq: 1)
        store.setData(runningSession, for: API.getChat(id: "c1"))
        store.setData(API.ListChatMessagesResponse(hasMore: false, messages: [ask]), for: API.listChatMessages(id: "c1", limit: 200))
        let route = NativeRouteMatch(screen: .chatDetail, path: "/chat/c1", params: ["id": "c1"], query: [:])
        let context = NativeScreenContext(match: route, store: store, chatStreams: streams) { _, _ in }
        let model = ChatTranscriptProbeModel(session: runningSession)
        let (view, window) = await host(TranscriptHost(model: model, context: context), width: 820, height: 680)
        defer { window.close() }

        // Stream a short (<=170 char) reply and receive chat.delta(done: true) before DB commit.
        let replyText = "All green — short replies stay pinned on screen with zero flicker."
        streams.handle(delta(1, replyText, reset: true))
        streams.handle(delta(2, "", done: true))
        await eventually(view) { textViews(containing: replyText, in: view).count == 1 }
        await settle(view)
        #expect(textViews(containing: replyText, in: view).count == 1)

        // Race: API.getChat returns `.idle` (messageCount: 2) while listChatMessages still has `[ask]`.
        let idleSession = makeSession(state: .idle, messageCount: 2)
        store.setData(idleSession, for: API.getChat(id: "c1"))
        model.session = idleSession
        await settle(view)
        #expect(
            textViews(containing: replyText, in: view).count == 1,
            "Streamed reply must stay mounted across the getChat-before-listChatMessages gap"
        )

        // Persisted reply row finally arrives: atomic swap with zero blank frame and zero duplicate.
        let persistedReply = API.ChatMessage(
            bodyMd: replyText,
            createdAt: "2026-11-30T00:00:04Z",
            id: "m2",
            role: .assistant,
            runId: "r1",
            seq: 2
        )
        store.setData(
            API.ListChatMessagesResponse(hasMore: false, messages: [ask, persistedReply]),
            for: API.listChatMessages(id: "c1", limit: 200)
        )
        await settle(view)
        #expect(
            textViews(containing: replyText, in: view).count == 1,
            "Persisted reply should replace the live stream cleanly, rendered exactly once"
        )
    }

    @Test("streaming a rich chart fence never flashes raw JSON while open or after closing mid-stream")
    func streamingRichChartRendersPlaceholderThenNativeCardWithoutRawJSON() async {
        let streams = ChatStreamStore(throttleInterval: .zero)
        let route = NativeRouteMatch(screen: .chatDetail, path: "/chat/c1", params: ["id": "c1"], query: [:])
        let context = NativeScreenContext(match: route, store: QueryStore(), chatStreams: streams) { _, _ in }
        let model = ChatLiveCaptionProbeModel()
        var frames: [String: CGRect] = [:]
        let (view, window) = await host(CanvasHost(model: model, context: context) { frames = $0 }, width: 520, height: 640)
        defer { window.close() }

        // 1. Stream prose + incomplete rich chart JSON (unclosed fence).
        let openChart = """
        Here is quarterly revenue:

        ```chart
        {"type":"bar","title":"Q4 Revenue","categories":["Oct","Nov","Dec"],"series":[{"name":"ARR","values":[12,15
        """
        streams.handle(delta(1, openChart, reset: true))
        await eventually(view) { (frames["canvas"]?.height ?? 0) >= 200 }
        await settle(view)

        #expect(textViews(containing: "Here is quarterly revenue:", in: view).count == 1)
        #expect(textViews(containing: "\"categories\"", in: view).isEmpty, "Unclosed chart JSON must never render in MarkdownTextView")
        #expect((frames["canvas"]?.height ?? 0) >= 200, "Blueprint placeholder should reserve visual height upfront")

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
            CanvasHost(model: model, context: context, suppressInlineMaps: true) { frames = $0 },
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
        #expect((frames["canvas"]?.height ?? 0) < 120, "Map blueprint placeholder must not render when inline maps are suppressed")

        streams.handle(delta(2, "}],\"routes\":[{\"label\":\"Drive\",\"points\":[[45.52,-122.68],[45.53,-122.67]]}]}\n```\n\nAbout 8 minutes by car.", reset: false))
        await eventually(view) { !textViews(containing: "About 8 minutes by car.", in: view).isEmpty }
        await settle(view)

        #expect(textViews(containing: "About 8 minutes by car.", in: view).count == 1)
        #expect(textViews(containing: "Coffee Run", in: view).isEmpty)
        #expect((frames["canvas"]?.height ?? 0) < 150, "Inline map card must not render in the Maps docked chat")
    }

    @Test("a turn's stored opening line shows once, as a quiet note above its reply")
    func storedOpeningLineShowsAsItsRepliesWorkNote() async throws {
        let store = QueryStore()
        let session = API.ChatSession(
            agent: API.AgentRef(colorIndex: 0, handle: "judy", id: "agent-1", name: "Judy"),
            archived: false,
            createdAt: "2026-12-06T10:00:00Z",
            currentRunId: nil,
            harness: .claudeCode,
            id: "c1",
            messageCount: 3,
            model: "claude-opus-4-6",
            revision: 3,
            state: .idle,
            title: "Flaky test",
            unread: 0,
            updatedAt: "2026-12-06T10:01:00Z"
        )
        let opening = "On it, let me reproduce the flake before touching anything."
        let answer = "The flake is a shared temp dir, so each test now gets its own."
        let messages = [
            API.ChatMessage(bodyMd: "Why is the export test flaky?", createdAt: "2026-12-06T10:00:00Z", id: "m1", role: .user, seq: 1),
            API.ChatMessage(bodyMd: opening, createdAt: "2026-12-06T10:01:00Z", id: "m2", role: .assistant, runId: "r1", seq: 2, turnSeq: 1),
            API.ChatMessage(bodyMd: answer, createdAt: "2026-12-06T10:01:00Z", id: "m3", role: .assistant, runId: "r1", seq: 3, turnSeq: 1),
        ]
        store.setData(session, for: API.getChat(id: "c1"))
        store.setData(API.ListChatMessagesResponse(hasMore: false, messages: messages), for: API.listChatMessages(id: "c1", limit: 200))
        let context = NativeScreenContext(
            match: NativeRouteMatch(screen: .chatDetail, path: "/chat/c1", params: ["id": "c1"], query: [:]),
            store: store,
            chatStreams: ChatStreamStore(throttleInterval: .zero)
        ) { _, _ in }
        let theme = ThemeTokens(mode: .dark, colors: ["text": "#EEEDF3", "text-secondary": "#A4A1B3"])
        let (view, window) = await host(
            TranscriptHost(model: ChatTranscriptProbeModel(session: session), context: context, theme: theme),
            width: 620,
            height: 640
        )
        defer { window.close() }

        await eventually(view) { !textViews(containing: answer, in: view).isEmpty }
        await settle(view)
        let notes = textViews(containing: opening, in: view)
        #expect(notes.count == 1, "The opening line shows exactly once")
        let note = try #require(notes.first)
        let reply = try #require(textViews(containing: answer, in: view).first)
        let noteInk = try #require(ink(of: note))
        let replyInk = try #require(ink(of: reply))
        #expect(noteInk != replyInk, "The opening line reads as a note, not a second reply")

        let noteFrame = note.convert(note.bounds, to: nil)
        let replyFrame = reply.convert(reply.bounds, to: nil)
        #expect(abs(noteFrame.minX - replyFrame.minX) < 0.5, "Note and reply share one text column")
        // AppKit window coordinates grow upward: the note sits just above the answer, inside its row.
        #expect(noteFrame.minY > replyFrame.maxY - 0.5)
        #expect(noteFrame.minY - replyFrame.maxY < 24, "No second reply header between note and answer")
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
            TranscriptHost(model: ChatTranscriptProbeModel(session: session), context: chatContext, suppressInlineMaps: false),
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
            TranscriptHost(model: ChatTranscriptProbeModel(session: session), context: mapsContext, suppressInlineMaps: true),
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
