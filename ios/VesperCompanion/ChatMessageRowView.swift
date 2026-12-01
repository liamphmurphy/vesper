import PhotosUI
import SwiftUI
import UIKit
import VesperCore

// MARK: - Message Row (All 30 ChatMessageSegment Cases + Attachments + Sources)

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
        if isUser {
            userBubble
                .contextMenu { messageContextMenu(includeReadAloud: false) }
        } else if isSystem {
            Text(parsed.typedBody)
                .font(.caption)
                .foregroundStyle(.secondary)
                .padding(.horizontal, 10)
                .padding(.vertical, 6)
                .frame(maxWidth: .infinity, alignment: .center)
                .background(Color.secondary.opacity(0.08), in: RoundedRectangle(cornerRadius: 10))
        } else {
            assistantMessage
                .contextMenu { messageContextMenu(includeReadAloud: true) }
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
                        .foregroundStyle(.orange)
                }
                if let attachments = message.attachments, !attachments.isEmpty {
                    attachmentsView(attachments)
                }
                if !parsed.typedBody.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
                    ChatRichMarkdownView(markdown: parsed.typedBody, foreground: .white)
                        .padding(.horizontal, 12)
                        .padding(.vertical, 9)
                        .background(Color.accentColor, in: RoundedRectangle(cornerRadius: 16))
                }
            }
        }
    }

    private var assistantMessage: some View {
        VStack(alignment: .leading, spacing: 8) {
            HStack(spacing: 6) {
                if let persona = message.persona?.name, !persona.isEmpty {
                    Text(persona)
                        .font(.caption.weight(.semibold))
                        .foregroundStyle(.secondary)
                }
                if let cost = ChatTurnActivity.replyCost(message.costUsd) {
                    Text(cost)
                        .font(.caption2.monospacedDigit())
                        .foregroundStyle(.tertiary)
                }
                if message.bookmarked == true {
                    Image(systemName: "bookmark.fill")
                        .font(.caption2)
                        .foregroundStyle(.orange)
                }
                Spacer()
                HStack(spacing: 12) {
                    Button {
                        onToggleReadAloud(message, speakerName)
                    } label: {
                        Image(systemName: isReadingAloud ? "stop.circle.fill" : "speaker.wave.2")
                            .font(.caption)
                            .foregroundStyle(isReadingAloud ? Color.accentColor : Color.secondary)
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
                            .foregroundStyle(message.bookmarked == true ? Color.orange : Color.secondary)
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

            if !parsed.entityRefs.isEmpty {
                ScrollView(.horizontal, showsIndicators: false) {
                    HStack(spacing: 6) {
                        ForEach(parsed.entityRefs) { ref in
                            Label(ref.displayLabel, systemImage: entityIcon(ref))
                                .font(.caption2.weight(.medium))
                                .padding(.horizontal, 8)
                                .padding(.vertical, 4)
                                .background(Color.accentColor.opacity(0.12), in: Capsule())
                                .foregroundStyle(Color.accentColor)
                        }
                    }
                }
            }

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
        .padding(12)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(Color(.tertiarySystemBackground), in: RoundedRectangle(cornerRadius: 14))
    }

    @ViewBuilder
    private func attachmentsView(_ attachments: [API.ChatAttachment]) -> some View {
        VStack(alignment: isUser ? .trailing : .leading, spacing: 6) {
            ForEach(attachments, id: \.id) { att in
                if ChatCardDisplay.isImageAttachment(contentType: att.contentType) {
                    AuthenticatedRemoteImage(
                        client: client,
                        path: "/api/v1/chat-attachments/\(att.id)/content",
                        maxHeight: 220
                    )
                } else {
                    HStack(spacing: 6) {
                        Image(systemName: "doc.fill")
                            .font(.caption)
                            .foregroundStyle(.secondary)
                        Text(att.filename)
                            .font(.caption)
                            .lineLimit(1)
                        Text(ChatCardDisplay.formattedFileSize(att.sizeBytes))
                            .font(.caption2)
                            .foregroundStyle(.secondary)
                    }
                    .padding(.horizontal, 10)
                    .padding(.vertical, 6)
                    .background(Color(.secondarySystemBackground), in: RoundedRectangle(cornerRadius: 8))
                }
            }
        }
    }

    @ViewBuilder
    private func segmentView(_ segment: ChatMessageSegment) -> some View {
        switch segment {
        case .markdown(let text):
            ChatRichMarkdownView(markdown: text)
        case .embedded(let kind, let source, let info, _):
            ChatEmbeddedBlockView(kind: kind, source: source, info: info)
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
                chosenOption: card.chosenOption(nextMessageBody: nextMessageBody),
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
            ChatSimpleActionCardView(
                icon: "flowchart.fill",
                tint: .purple,
                title: "Workflow",
                subtitle: card.input
            )
        case .canvas(let id):
            ChatSimpleActionCardView(
                icon: "rectangle.and.pencil.and.ellipsis",
                tint: .indigo,
                title: "Canvas",
                subtitle: "Open on Mac (\(id.prefix(8))…)"
            )
        case .pdf(let id):
            ChatSimpleActionCardView(
                icon: "doc.richtext.fill",
                tint: .red,
                title: "PDF Document",
                subtitle: "Saved in Library (\(id.prefix(8))…)"
            )
        case .researchPlan(let plan):
            ChatSimpleActionCardView(
                icon: "doc.text.magnifyingglass",
                tint: .teal,
                title: plan.title.isEmpty ? "Research Plan" : plan.title,
                subtitle: plan.questions.map(\.question).joined(separator: " · ")
            )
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
        case .invalidBlock(let kind, let error, let source):
            ChatInvalidBlockCardView(kind: kind, error: error, source: source)
        }
    }

    private func entityIcon(_ ref: ChatEntityRef) -> String {
        switch ref {
        case .page: "doc.text"
        }
    }
}
