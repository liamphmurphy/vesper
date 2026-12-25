import PhotosUI
import SwiftUI
import UIKit
import VesperCore

// MARK: - Message Row (All 31 ChatMessageSegment Cases + Attachments + Sources)

struct MessageRowView: View {
    let chatId: String
    let message: API.ChatMessage
    let parsed: ParsedChatMessage
    let nextMessageBody: String?
    let isRunning: Bool
    let isReadingAloud: Bool
    let client: APIClient?
    let onSendReply: (String) -> Void
    let onCopy: (String) -> Void
    let onQuote: (String) -> Void
    let onToggleBookmark: (API.ChatMessage) -> Void
    let onToggleReadAloud: (API.ChatMessage, String) -> Void
    /// Edit a sent user message (nil hides the action).
    var onEdit: ((API.ChatMessage) -> Void)? = nil
    /// Fork the chat from this message into a new chat (nil hides the action).
    var onFork: ((API.ChatMessage) -> Void)? = nil
    /// Open or start an aside thread anchored on this message (nil hides the action).
    var onOpenAside: ((API.ChatMessage) -> Void)? = nil

    private var isUser: Bool { message.role.rawValue == "user" }
    private var isSystem: Bool { message.role.rawValue == "system" }
    private var speakerName: String { message.persona?.name ?? "Assistant" }

    var body: some View {
        Group {
            if isUser {
                userBubble
                    .contextMenu { messageContextMenu(includeReadAloud: false) }
            } else if isSystem {
                // Generated audio and video can hang off a system message (a tool posts it).
                VStack(spacing: 8) {
                    ChatMessageMediaView(chatId: chatId, messageId: message.id, client: client)
                    Text(parsed.typedBody)
                        .font(.caption)
                        .foregroundStyle(.secondary)
                        .padding(.horizontal, 10)
                        .padding(.vertical, 6)
                        .frame(maxWidth: .infinity, alignment: .center)
                        .background(Color.secondary.opacity(0.08), in: RoundedRectangle(cornerRadius: 10))
                }
            } else {
                assistantMessage
                    .contextMenu { messageContextMenu(includeReadAloud: true) }
            }
        }
        // On the row, not the media view: a view with nothing to show never appears, so its own
        // task would never fetch the media that would give it something to show.
        .task(id: message.id) {
            guard !isUser else { return }
            await ChatMediaStore.shared.watch(chatId: chatId, messageId: message.id, client: client)
        }
    }

    @ViewBuilder
    private func messageContextMenu(includeReadAloud: Bool) -> some View {
        Button {
            onCopy(parsed.typedBody.isEmpty ? message.bodyMd : parsed.typedBody)
        } label: {
            Label("Copy", systemImage: "doc.on.doc")
        }
        Button {
            onQuote(parsed.typedBody.isEmpty ? message.bodyMd : parsed.typedBody)
        } label: {
            Label("Quote in Reply", systemImage: "arrowshape.turn.up.left")
        }
        if isUser, let onEdit {
            Button {
                onEdit(message)
            } label: {
                Label("Edit", systemImage: "pencil")
            }
        }
        if let onOpenAside {
            Button {
                onOpenAside(message)
            } label: {
                Label("Aside", systemImage: "text.bubble")
            }
        }
        if let onFork {
            Button {
                onFork(message)
            } label: {
                Label("Fork from Here", systemImage: "arrow.triangle.branch")
            }
        }
        Button {
            onToggleBookmark(message)
        } label: {
            Label(
                message.bookmarked == true ? "Remove Bookmark" : "Bookmark",
                systemImage: message.bookmarked == true ? "bookmark.slash" : "bookmark"
            )
        }
        if includeReadAloud {
            Button {
                onToggleReadAloud(message, speakerName)
            } label: {
                Label(
                    isReadingAloud ? "Stop Reading" : "Read Aloud",
                    systemImage: isReadingAloud ? "stop.circle" : "speaker.wave.2"
                )
            }
        }
    }

    private var userBubble: some View {
        HStack {
            Spacer(minLength: 44)
            VStack(alignment: .trailing, spacing: 6) {
                if message.bookmarked == true {
                    Label("Pinned", systemImage: "bookmark.fill")
                        .font(.caption2.weight(.medium))
                        .foregroundStyle(Dusk.human)
                }
                if let attachments = message.attachments, !attachments.isEmpty {
                    attachmentsView(attachments)
                }
                if !parsed.typedBody.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
                    // The desktop's sent bubble: the selected fill, a tucked bottom-trailing corner.
                    ChatRichMarkdownView(markdown: parsed.typedBody, foreground: Dusk.text)
                        .padding(.horizontal, 13)
                        .padding(.vertical, 9)
                        .background(
                            Dusk.selected,
                            in: UnevenRoundedRectangle(
                                topLeadingRadius: 16,
                                bottomLeadingRadius: 16,
                                bottomTrailingRadius: 4,
                                topTrailingRadius: 16,
                                style: .continuous
                            )
                        )
                }
            }
        }
    }

    private var assistantMessage: some View {
        VStack(alignment: .leading, spacing: 8) {
            HStack(spacing: 6) {
                if let persona = message.persona {
                    Circle()
                        .fill(Color(personaHex: persona.color))
                        .frame(width: 8, height: 8)
                    if !persona.name.isEmpty {
                        Text(persona.name)
                            .font(.subheadline.weight(.semibold))
                            .foregroundStyle(Dusk.text)
                    }
                }
                if let cost = taReplyCost(cost: message.costUsd) {
                    Text(cost)
                        .font(.caption2.monospacedDigit())
                        .foregroundStyle(Dusk.soft)
                }
                if message.bookmarked == true {
                    Image(systemName: "bookmark.fill")
                        .font(.caption2)
                        .foregroundStyle(Dusk.human)
                }
                Spacer()
                HStack(spacing: 12) {
                    Button {
                        onToggleReadAloud(message, speakerName)
                    } label: {
                        Image(systemName: isReadingAloud ? "stop.circle.fill" : "speaker.wave.2")
                            .font(.caption)
                            .foregroundStyle(isReadingAloud ? Dusk.accent : Dusk.soft)
                    }
                    .buttonStyle(.plain)

                    Button {
                        onQuote(message.bodyMd)
                    } label: {
                        Image(systemName: "arrowshape.turn.up.left")
                            .font(.caption)
                            .foregroundStyle(.secondary)
                    }
                    .buttonStyle(.plain)

                    Button {
                        onToggleBookmark(message)
                    } label: {
                        Image(systemName: message.bookmarked == true ? "bookmark.fill" : "bookmark")
                            .font(.caption)
                            .foregroundStyle(message.bookmarked == true ? Dusk.human : Dusk.soft)
                    }
                    .buttonStyle(.plain)

                    Button {
                        onCopy(message.bodyMd)
                    } label: {
                        Image(systemName: "doc.on.doc")
                            .font(.caption)
                            .foregroundStyle(.secondary)
                    }
                    .buttonStyle(.plain)
                }
            }

            if let attachments = message.attachments, !attachments.isEmpty {
                attachmentsView(attachments)
            }

            ForEach(Array(parsed.segments.enumerated()), id: \.offset) { _, segment in
                segmentView(segment)
            }

            ChatMessageMediaView(chatId: chatId, messageId: message.id, client: client)

            ChatEntityCardsStripView(refs: parsed.entityRefs, client: client)

            if !parsed.sources.isEmpty {
                VStack(alignment: .leading, spacing: 4) {
                    Text("Sources")
                        .font(.caption2.weight(.semibold))
                        .foregroundStyle(.secondary)
                    ForEach(Array(parsed.sources.enumerated()), id: \.offset) { idx, src in
                        let label = src.number.map { "[\($0)] \(src.title)" } ?? "\(idx + 1). \(src.title)"
                        if let url = URL(string: src.url), src.url.hasPrefix("http") {
                            Link(label, destination: url)
                                .font(.caption)
                                .lineLimit(1)
                        } else {
                            Text(label)
                                .font(.caption)
                                .foregroundStyle(.secondary)
                                .lineLimit(1)
                        }
                    }
                }
                .padding(.top, 2)
            }
        }
        // Replies sit on the page with no bubble, as on the desktop.
        .padding(.vertical, 4)
        .frame(maxWidth: .infinity, alignment: .leading)
        // Pictures in the reply load through its server-checked link previews.
        .environment(\.chatReplyMessageId, message.id)
        .environment(\.chatAPIClient, client)
    }

    @ViewBuilder
    private func attachmentsView(_ attachments: [API.ChatAttachment]) -> some View {
        VStack(alignment: isUser ? .trailing : .leading, spacing: 6) {
            ForEach(attachments, id: \.id) { att in
                ChatAttachmentCardView(attachment: att, client: client)
            }
        }
    }

    @ViewBuilder
    private func segmentView(_ segment: ChatMessageSegment) -> some View {
        switch segment {
        case .markdown(let text):
            ChatRichMarkdownView(markdown: text)
        case .embedded(let kind, let source, let info, _):
            ChatEmbeddedBlockView(kind: kind, source: source, info: info, client: client)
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
            ChatCompareImagesCardView(spec: spec, client: client)
        case .graph(let spec):
            ChatGraphCardView(spec: spec)
        case .plot(let spec):
            ChatPlotCardView(spec: spec)
        case .map(let spec):
            ChatMapCardView(spec: spec)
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
            ChatChoicesCardView(
                card: card,
                chosenOption: ccChatChoicesChosenOption(card: card, nextMessageBody: nextMessageBody),
                disabled: isRunning,
                onSelect: onSendReply
            )
        case .recommend(let cards):
            ChatRecommendCardsView(cards: cards)
        case .gallery(let spec):
            ChatGalleryCardView(spec: spec)
        case .product(let spec):
            ChatProductCardView(spec: spec)
        case .workflowRun(let card):
            ChatWorkflowRunCardView(chatId: chatId, messageId: message.id, card: card, client: client)
        case .canvas(let id):
            ChatCanvasRefCardView(chatId: chatId, canvasId: id, client: client)
        case .pdf(let id):
            ChatPDFCardView(itemId: id, client: client)
        case .researchPlan(let plan):
            ChatResearchPlanCardView(chatId: chatId, messageId: message.id, plan: plan, client: client)
        case .callout(let callout):
            ChatCalloutCardView(callout: callout)
        case .checklist(let checklist):
            ChatChecklistCardView(
                chatId: chatId,
                messageId: message.id,
                checklist: checklist,
                persistedState: message.checklistState,
                client: client
            )
        case .composed(let source):
            ChatComposedLayoutView(source: source, mayBeStreaming: isRunning)
        case .richBlock(let block, _, _):
            ChatRichBlockFallbackView(block: block)
        case .invalidBlock(let kind, let error, let source):
            ChatInvalidBlockCardView(kind: kind, error: error, source: source)
        }
    }
}
