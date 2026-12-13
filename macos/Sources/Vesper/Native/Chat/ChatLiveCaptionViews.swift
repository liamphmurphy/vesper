import SwiftUI
import VesperCore

// MARK: - Unified Live Stream Canvas (3B: Text-First + Bottom Diorama)
//
// A running turn's streamed text renders in ONE unified canvas (`ChatLiveStreamCanvasView`)
// mounted above the bottom activity diorama card. Every segment — opening line, mid-turn updates,
// and the final reply — streams directly here with one `ChatStreamingTextController`, so crossing
// 170 characters or a markdown block never teleports text out of a card caption or replays pacing,
// and tool-call resets simply settle the closing block in place at its exact index.
//
// This leaf view observes `rawTextRevision` on its own, so tokens redraw only the canvas without
// re-folding the enclosing card's run events.

/// The chat's live stream when it belongs to the run the card shows.
@MainActor
func chatLiveStream(_ context: NativeScreenContext, chatId: String, runId: String?) -> ChatStreamingTurn? {
    guard let turn = context.chatStreams.stream(for: chatId) else { return nil }
    guard runId == nil || runId?.isEmpty == true || turn.runId.isEmpty || turn.runId == runId else {
        return nil
    }
    return turn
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
/// Closed rich fences render natively mid-stream instead of flashing raw JSON code blocks while
/// trailing prose continues, and unclosed rich fences display the hybrid blueprint placeholder.
private struct ChatLiveMarkdownBlock: View {
    @Environment(\.vesperTheme) private var theme
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    let chatId: String
    let runId: String?
    let display: StreamingMarkdownDisplay
    let live: Bool
    let fadeInitial: Bool
    /// Theme colour token for prose: work notes draw in `text-secondary`, the reply in `text`.
    var textColor = "text"
    var suppressInlineMaps: Bool = false

    private var streamMessageKey: String {
        let suffix = (runId?.isEmpty == false ? runId! : chatId)
        return "stream-\(suffix)"
    }

    private static func mayContainRichSegments(_ markdown: String) -> Bool {
        markdown.contains("```")
            || markdown.contains("~~~")
            || markdown.contains("$$")
            || markdown.contains("> [!")
    }

    var body: some View {
        let pendingRichBlock = display.visiblePendingRichBlock(suppressInlineMaps: suppressInlineMaps)
        let usesSegments = !display.markdown.isEmpty && Self.mayContainRichSegments(display.markdown)
        let segments: [ChatMessageSegment] = usesSegments
            ? ChatTranscriptLogic.parseSegments(display.markdown, suppressInlineMaps: suppressInlineMaps)
            : []
        let hasPlainMarkdown = !display.markdown.isEmpty && !usesSegments
        let hasVisible = hasPlainMarkdown || !segments.isEmpty || (live && pendingRichBlock != nil)

        if hasVisible {
            VStack(alignment: .leading, spacing: 10) {
                if usesSegments {
                    let lastMarkdownIndex = segments.lastIndex {
                        if case .markdown = $0 { return true }
                        return false
                    }
                    ForEach(Array(segments.enumerated()), id: \.offset) { idx, segment in
                        liveSegmentView(
                            segment,
                            fadeTail: live && !reduceMotion && pendingRichBlock == nil && idx == lastMarkdownIndex
                        )
                    }
                } else if hasPlainMarkdown {
                    MarkdownView(
                        markdown: display.markdown,
                        textStyle: .chat,
                        textColor: textColor,
                        chat: true,
                        streamingFade: live && !reduceMotion,
                        fadeInitialContent: fadeInitial
                    )
                }
                if live, let pending = pendingRichBlock {
                    ChatStreamingRichBlockPlaceholderView(pending: pending)
                        .transition(.opacity)
                }
            }
            .animation(.easeOut(duration: 0.2), value: pendingRichBlock?.kind)
        }
    }

    @ViewBuilder
    private func liveSegmentView(_ segment: ChatMessageSegment, fadeTail: Bool) -> some View {
        switch segment {
        case .markdown(let text):
            MarkdownView(
                markdown: text,
                textStyle: .chat,
                textColor: textColor,
                chat: true,
                streamingFade: fadeTail,
                fadeInitialContent: fadeInitial
            )
        case .embedded(let kind, let source, let info, let index):
            EmbeddedBlockView(kind: kind, source: source, messageID: streamMessageKey, info: info, index: index)
        case .chart(let spec):
            ChatChartCardView(spec: spec)
        case .stats(let spec):
            ChatStatsCardView(spec: spec)
        case .diff(let spec):
            ChatDiffCardView(spec: spec)
        case .compare(let spec):
            ChatCompareCardView(spec: spec)
        case .timeline(let spec):
            ChatTimelineCardView(spec: spec)
        case .tree(let spec):
            ChatTreeCardView(spec: spec)
        case .compareImages(let spec):
            ChatCompareImagesCardView(spec: spec)
        case .graph(let spec):
            ChatGraphCardView(spec: spec)
        case .plot(let spec):
            ChatPlotCardView(spec: spec)
        case .map(let spec):
            if !suppressInlineMaps {
                ChatMapCardView(spec: spec)
            }
        case .dataTable(let spec):
            ChatDataTableCardView(spec: spec)
        case .codeGroup(let spec):
            ChatCodeGroupCardView(spec: spec)
        case .kv(let spec):
            ChatKVCardView(spec: spec)
        case .jsonTree(let spec):
            ChatJSONTreeCardView(spec: spec)
        case .http(let spec):
            ChatHTTPCardView(spec: spec)
        case .tabs(let spec):
            ChatTabsCardView(spec: spec)
        case .details(let spec):
            ChatDetailsCardView(spec: spec)
        case .choices(let card):
            ChatChoicesCardView(card: card, chosenOption: nil, disabled: true, onSelect: { _ in })
        case .pdf(let id):
            ChatPDFCardView(itemId: id)
        case .callout(let callout):
            ChatCalloutView(callout: callout)
        case .recommend(let cards):
            ChatStreamingSettlingCardView(
                badge: "LINKS",
                title: cards.count == 1 ? (cards[0].note.isEmpty ? cards[0].url : cards[0].note) : "\(cards.count) recommendations",
                detail: "Finishing turn to load previews…"
            )
        case .gallery(let spec):
            ChatStreamingSettlingCardView(
                badge: "GALLERY",
                title: spec.title?.isEmpty == false ? spec.title! : "Image gallery",
                detail: "\(spec.items.count) \(spec.items.count == 1 ? "image" : "images") ready"
            )
        case .product(let spec):
            ChatStreamingSettlingCardView(
                badge: "PRODUCTS",
                title: spec.title?.isEmpty == false ? spec.title! : "Product comparison",
                detail: "\(spec.items.count) \(spec.items.count == 1 ? "item" : "items") ready"
            )
        case .workflowRun(let card):
            ChatStreamingSettlingCardView(
                badge: "WORKFLOW",
                title: card.input.isEmpty ? "Workflow ready" : card.input,
                detail: "Finishing turn…"
            )
        case .canvas(let id):
            ChatStreamingSettlingCardView(
                badge: "CANVAS",
                title: "Canvas ready",
                detail: id
            )
        case .researchPlan(let plan):
            ChatStreamingSettlingCardView(
                badge: "PLAN",
                title: plan.title.isEmpty ? "Research plan" : plan.title,
                detail: "Finishing turn…"
            )
        case .checklist(let checklist):
            ChatStreamingSettlingCardView(
                badge: "CHECKLIST",
                title: "\(checklist.items.count) \(checklist.items.count == 1 ? "item" : "items")",
                detail: "Interactive once turn finishes…"
            )
        case .richBlock(let block, let source, let index):
            ChatRichBlockView(
                block: block,
                env: ChatRichBlockEnv(
                    chatId: chatId,
                    messageId: streamMessageKey,
                    index: index,
                    source: source,
                    isRunning: live,
                    nextMessageBody: nil,
                    onSendReply: { _ in "Wait for the reply to finish." }
                )
            )
        case .invalidBlock(let kind, let error, let source):
            ChatInvalidBlockView(kind: kind, error: error, source: source)
        }
    }
}

/// Unified text-first streaming canvas mounted above the bottom activity diorama.
///
/// Settled segments (closed by tool-call resets or recovered from `confirmedOpening` on a mid-turn
/// reconnect) stay pinned at indices `0..<settled.count`; the live streaming segment renders at
/// index `settled.count` using one persistent `ChatStreamingTextController`, so settling on reset
/// keeps the exact same SwiftUI identity and position with zero unmount, teleport, or replay.
struct ChatLiveStreamCanvasView: View {
    @Environment(NativeScreenContext.self) private var context
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    let chatId: String
    let runId: String?
    let chatEnteredAt: Date
    /// The run events' opening line, used when joining mid-turn after the opening line closed.
    let confirmedOpening: String?
    /// The turn is handing off to its stored reply, so the streaming segment is the reply.
    var isSettling: Bool = false
    /// The run's timing phase: `writing_reply` marks the streaming segment as the reply.
    var timingPhase: ChatTurnTimingPhase = .thinking
    /// Gap between the avatar and the text column, where work notes draw their rail.
    var railGutter: CGFloat = 10
    /// The turn's work log carries the notes a tool call has already closed, so only the line still
    /// streaming (a note or the reply) draws here.
    var hoistsSettledNotes = false
    var suppressInlineMaps: Bool = false
    let onTextGrowth: @MainActor () -> Void

    private static let blockSpacing: CGFloat = 10

    @State private var controller = ChatStreamingTextController()

    private struct Block: Identifiable {
        /// Position among this turn's text blocks, so a live segment keeps its SwiftUI view
        /// identity when a tool reset settles it in place.
        let id: Int
        let display: StreamingMarkdownDisplay
        let live: Bool
        let fadeInitial: Bool
        /// A work note rather than the reply (`ChatWorkNoteLogic`).
        let isNote: Bool
        let tag: ChatIntentTag?
        /// Characters streamed for this block, counting a tag prefix the note no longer shows.
        let streamedLength: Int
    }

    var body: some View {
        let turn = chatLiveStream(context, chatId: chatId, runId: runId)
        // Build `key` in body before inspecting `rawText` so reading `rawTextRevision` subscribes
        // this leaf view to every token delta while `rawText` stays `@ObservationIgnored`.
        let placed = ChatLiveCaptionLogic.streamBlocks(
            closedSegments: turn?.closedSegments ?? [],
            liveText: turn?.rawText ?? "",
            confirmedOpening: confirmedOpening
        )
        let key = ChatLiveStreamPacing.SyncKey(
            chatId: chatId,
            turn: turn,
            isLive: placed.hasLive,
            reduceMotion: reduceMotion
        )
        let blocks: [Block] = {
            // A tool call closed every settled segment, so each is a work note.
            var out = placed.settled.enumerated().map { index, text in
                let note = ChatWorkNoteLogic.tagged(text)
                return Block(
                    id: index,
                    display: StreamingMarkdownDisplay(markdown: note.body),
                    live: false,
                    fadeInitial: false,
                    isNote: true,
                    tag: note.tag,
                    streamedLength: text.count
                )
            }
            if placed.hasLive, let turn {
                let paced = pacedDisplay(controller, chatId: chatId, turn: turn, chatEnteredAt: chatEnteredAt, reduceMotion: reduceMotion)
                if !paced.display.isEmpty {
                    let isNote = !ChatWorkNoteLogic.liveSegmentReadsAsReply(
                        turn.rawText,
                        isSettling: isSettling,
                        timingPhase: timingPhase
                    )
                    var display = paced.display
                    var tag: ChatIntentTag?
                    if isNote {
                        let note = ChatWorkNoteLogic.tagged(display.markdown)
                        display.markdown = note.body
                        tag = note.tag
                    }
                    out.append(Block(
                        id: out.count,
                        display: display,
                        live: true,
                        fadeInitial: paced.fadeInitial,
                        isNote: isNote,
                        tag: tag,
                        streamedLength: paced.display.markdown.count
                    ))
                }
            }
            return out
        }()

        // Ids keep counting settled blocks, so the live one keeps its view when a tool call settles it.
        let shown = hoistsSettledNotes ? blocks.filter { $0.live || !$0.isNote } : blocks
        if !shown.isEmpty {
            VStack(alignment: .leading, spacing: Self.blockSpacing) {
                ForEach(Array(shown.enumerated()), id: \.element.id) { position, block in
                    let joinsNoteAbove = position > 0 && shown[position - 1].isNote
                    HStack(alignment: .top, spacing: 6) {
                        if let tag = block.tag {
                            ChatWorkNoteTagPill(tag: tag)
                                .padding(.top, 2)
                        }
                        ChatLiveMarkdownBlock(
                            chatId: chatId,
                            runId: runId,
                            display: block.display,
                            live: block.live,
                            fadeInitial: block.fadeInitial,
                            textColor: block.isNote ? "text-secondary" : "text",
                            suppressInlineMaps: suppressInlineMaps
                        )
                    }
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .chatWorkNoteRail(
                        block.isNote,
                        tag: block.tag,
                        live: block.live,
                        gutter: railGutter,
                        joinsAbove: joinsNoteAbove ? Self.blockSpacing : 0
                    )
                    .animation(.easeOut(duration: 0.2), value: block.isNote)
                }
            }
            .modifier(ChatLiveStreamPacing(
                controller: controller,
                key: key,
                turn: turn,
                chatEnteredAt: chatEnteredAt,
                renderedLength: blocks.reduce(0) { $0 + $1.streamedLength },
                onTextGrowth: onTextGrowth
            ))
        }
    }
}
