import SwiftUI
import VesperCore

// MARK: - Live Caption Slots
//
// A running turn's streamed text renders in three slots of `ChatLiveActivityCardView`, placed by
// `ChatLiveCaptionLogic.voice`: the first line above the card, later short lines in the card's
// caption, and longer ones under the card. A tool call's `chat.delta` reset only settles the
// line where it already is, so nothing mounts as a chat bubble and then vanishes.
//
// Each slot observes the stream itself, so tokens redraw the slot without re-folding the card's
// run events.

/// The chat's live stream when it belongs to the run the card shows.
@MainActor
private func liveStream(_ context: NativeScreenContext, chatId: String, runId: String?) -> ChatStreamingTurn? {
    guard let turn = context.chatStreams.stream(for: chatId) else { return nil }
    guard runId == nil || runId?.isEmpty == true || turn.runId.isEmpty || turn.runId == runId else {
        return nil
    }
    return turn
}

@MainActor
private func voice(of turn: ChatStreamingTurn?, confirmedOpening: String?) -> ChatLiveVoice {
    guard let turn else { return ChatLiveVoice() }
    return ChatLiveCaptionLogic.voice(
        closedSegments: turn.closedSegments,
        liveText: turn.rawText,
        confirmedOpening: confirmedOpening
    )
}

/// The paced text a slot shows while its line streams.
@MainActor
private func pacedDisplay(
    _ controller: ChatStreamingTextController,
    chatId: String,
    turn: ChatStreamingTurn,
    chatEnteredAt: Date,
    reduceMotion: Bool
) -> (display: StreamingMarkdownDisplay, fadeInitial: Bool) {
    if reduceMotion {
        return (turn.display, false)
    }
    // Read before the sync check so the slot observes the controller's pacing from its first
    // render; otherwise it keeps showing the preview until another delta arrives.
    let paced = controller.display
    if controller.isSynced(chatId: chatId, turn: turn) {
        return (paced, controller.fadeInitialContent)
    }
    return ChatStreamingTextController.initialPreview(for: turn, chatEnteredAt: chatEnteredAt, reduceMotion: reduceMotion)
}

/// Paces the stream into a slot only while that slot holds the streaming line, and reports
/// growth so the transcript can stay pinned to the bottom.
private struct ChatLiveStreamPacing: ViewModifier {
    /// The stream state pacing follows. Build it in the slot's body: reading the stream's
    /// revision there is what redraws the slot on each delta, since `rawText` isn't observed.
    struct SyncKey: Equatable {
        let chatId: String
        let turnId: String?
        let segmentGeneration: Int
        let rawTextRevision: UInt64
        let isDone: Bool
        let isLive: Bool
        let reduceMotion: Bool

        @MainActor
        init(chatId: String, turn: ChatStreamingTurn?, isLive: Bool, reduceMotion: Bool) {
            self.chatId = chatId
            turnId = turn?.turnId
            segmentGeneration = turn?.segmentGeneration ?? 0
            rawTextRevision = turn?.rawTextRevision ?? 0
            isDone = turn?.isDone ?? false
            self.isLive = isLive
            self.reduceMotion = reduceMotion
        }
    }

    let controller: ChatStreamingTextController
    let key: SyncKey
    let turn: ChatStreamingTurn?
    let chatEnteredAt: Date
    let renderedLength: Int
    let onTextGrowth: @MainActor () -> Void

    func body(content: Content) -> some View {
        content
            .onAppear(perform: sync)
            .onChange(of: key) { _, _ in sync() }
            .onChange(of: renderedLength) { _, _ in onTextGrowth() }
            .onDisappear { controller.stop() }
    }

    private func sync() {
        guard key.isLive, let turn else {
            controller.stop()
            return
        }
        controller.sync(chatId: key.chatId, turn: turn, chatEnteredAt: chatEnteredAt, reduceMotion: key.reduceMotion)
    }
}

/// Streamed or settled reply-style text, rendered like a saved reply so settling never restyles it.
private struct ChatLiveMarkdownBlock: View {
    @Environment(\.vesperTheme) private var theme
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    let display: StreamingMarkdownDisplay
    let live: Bool
    let fadeInitial: Bool

    var body: some View {
        let p = theme.palette
        VStack(alignment: .leading, spacing: 10) {
            if !display.markdown.isEmpty {
                MarkdownView(
                    markdown: display.markdown,
                    textStyle: .chat,
                    chat: true,
                    streamingFade: live && !reduceMotion,
                    fadeInitialContent: fadeInitial
                )
            }
            if live, let pendingKind = display.pendingRichBlockKind {
                HStack(spacing: 8) {
                    ProgressView()
                        .controlSize(.small)
                    Text(ChatStreamingMarkdownLogic.placeholderLabel(for: pendingKind))
                        .font(.system(size: theme.pointSize(.small), weight: .medium))
                        .foregroundStyle(p.secondaryText)
                }
                .padding(.horizontal, 12)
                .padding(.vertical, 10)
                .frame(maxWidth: .infinity, minHeight: 42, alignment: .leading)
                .background(theme.swiftUIColor("surface-sunken", fallback: p.surface), in: RoundedRectangle(cornerRadius: 10))
                .overlay(RoundedRectangle(cornerRadius: 10).stroke(p.border))
            }
        }
    }
}

/// The turn's first line, above the working card. It streams here and stays here: a tool call
/// makes it the opening line the finished turn stores here, and a turn without tools makes it
/// the reply, which renders in the same place.
struct ChatLiveOpeningSlot: View {
    @Environment(NativeScreenContext.self) private var context
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    let chatId: String
    let runId: String?
    let chatEnteredAt: Date
    /// The run events' opening line, used once the stream no longer has it (e.g. after a reconnect).
    let confirmedOpening: String?
    let onTextGrowth: @MainActor () -> Void

    @State private var controller = ChatStreamingTextController()

    var body: some View {
        let turn = liveStream(context, chatId: chatId, runId: runId)
        let placed = voice(of: turn, confirmedOpening: confirmedOpening)
        let isLive = placed.live == .opening
        let key = ChatLiveStreamPacing.SyncKey(chatId: chatId, turn: turn, isLive: isLive, reduceMotion: reduceMotion)
        let shown: (display: StreamingMarkdownDisplay, fadeInitial: Bool)? = {
            if isLive, let turn {
                return pacedDisplay(controller, chatId: chatId, turn: turn, chatEnteredAt: chatEnteredAt, reduceMotion: reduceMotion)
            }
            let settled = placed.settledOpening ?? confirmedOpening
            return settled.map { (StreamingMarkdownDisplay(markdown: $0), false) }
        }()

        if let shown, !shown.display.isEmpty {
            ChatLiveMarkdownBlock(display: shown.display, live: isLive, fadeInitial: shown.fadeInitial)
                .modifier(ChatLiveStreamPacing(
                    controller: controller,
                    key: key,
                    turn: turn,
                    chatEnteredAt: chatEnteredAt,
                    renderedLength: shown.display.markdown.count,
                    onTextGrowth: onTextGrowth
                ))
        }
    }
}

/// The card's caption, in the telemetry pane beside the activity scene. A mid-turn line streams
/// here and settles in place when a tool call closes it; otherwise the slot shows the newest
/// narration the run events filed.
struct ChatLiveVoiceSlot: View {
    @Environment(NativeScreenContext.self) private var context
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    let chatId: String
    let runId: String?
    let chatEnteredAt: Date
    let confirmedOpening: String?
    let eventNarration: ChatDecisionNarration?
    let onTextGrowth: @MainActor () -> Void

    @State private var controller = ChatStreamingTextController()

    var body: some View {
        let turn = liveStream(context, chatId: chatId, runId: runId)
        let placed = voice(of: turn, confirmedOpening: confirmedOpening)
        let isLive = placed.live == .caption
        let key = ChatLiveStreamPacing.SyncKey(chatId: chatId, turn: turn, isLive: isLive, reduceMotion: reduceMotion)
        let narration: ChatDecisionNarration? = {
            if isLive, let turn {
                let paced = pacedDisplay(controller, chatId: chatId, turn: turn, chatEnteredAt: chatEnteredAt, reduceMotion: reduceMotion)
                return ChatLiveCaptionLogic.captionNarration(paced.display.markdown)
            }
            return placed.settledCaption.flatMap(ChatLiveCaptionLogic.captionNarration) ?? eventNarration
        }()

        if let narration {
            ChatNarrationCalloutView(narration: narration, live: isLive)
                .modifier(ChatLiveStreamPacing(
                    controller: controller,
                    key: key,
                    turn: turn,
                    chatEnteredAt: chatEnteredAt,
                    renderedLength: narration.text.count,
                    onTextGrowth: onTextGrowth
                ))
        }
    }
}

/// Mid-turn text that outgrew the caption, under the working card in the reply's own column (no
/// second persona header). A line that closes stays where it is for the rest of the turn.
struct ChatLiveReplySlot: View {
    @Environment(NativeScreenContext.self) private var context
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    let chatId: String
    let runId: String?
    let chatEnteredAt: Date
    let confirmedOpening: String?
    let onTextGrowth: @MainActor () -> Void

    @State private var controller = ChatStreamingTextController()

    private struct Block: Identifiable {
        /// The line's position among this turn's reply lines, so a streaming line keeps its view
        /// when it closes and becomes the newest settled one.
        let id: Int
        let display: StreamingMarkdownDisplay
        let live: Bool
        let fadeInitial: Bool
    }

    var body: some View {
        let turn = liveStream(context, chatId: chatId, runId: runId)
        let placed = voice(of: turn, confirmedOpening: confirmedOpening)
        let isLive = placed.live == .reply
        let key = ChatLiveStreamPacing.SyncKey(chatId: chatId, turn: turn, isLive: isLive, reduceMotion: reduceMotion)
        let blocks: [Block] = {
            var out = placed.settledReplies.enumerated().map { index, text in
                Block(id: index, display: StreamingMarkdownDisplay(markdown: text), live: false, fadeInitial: false)
            }
            if isLive, let turn {
                let paced = pacedDisplay(controller, chatId: chatId, turn: turn, chatEnteredAt: chatEnteredAt, reduceMotion: reduceMotion)
                out.append(Block(id: out.count, display: paced.display, live: true, fadeInitial: paced.fadeInitial))
            }
            return out
        }()

        if !blocks.isEmpty {
            VStack(alignment: .leading, spacing: 10) {
                ForEach(blocks) { block in
                    ChatLiveMarkdownBlock(display: block.display, live: block.live, fadeInitial: block.fadeInitial)
                }
            }
            .modifier(ChatLiveStreamPacing(
                controller: controller,
                key: key,
                turn: turn,
                chatEnteredAt: chatEnteredAt,
                renderedLength: blocks.reduce(0) { $0 + $1.display.markdown.count },
                onTextGrowth: onTextGrowth
            ))
        }
    }
}
