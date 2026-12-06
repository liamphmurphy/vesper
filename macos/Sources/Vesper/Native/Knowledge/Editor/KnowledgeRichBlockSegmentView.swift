import SwiftUI
import VesperCore

/// Renders a fenced rich block embedded inside `KnowledgeEditorView` or `DocEditorScreen`
/// using the exact same native SwiftUI cards as Chat, paired with an in-place "Edit source"
/// toggle for plain-text editing and live parse validation.
struct KnowledgeRichBlockSegmentView: View {
    @Environment(\.vesperTheme) private var theme

    /// Owner ID (page ID or canvas ID) used to scope interactive in-session block state.
    let ownerId: String
    let block: KnowledgeRichBlockModel
    let segmentIndex: Int
    var readOnly: Bool = false
    var findMatchCount: Int = 0
    var hasActiveFindMatch: Bool = false
    let onApplySource: (String) -> Void
    var onDelete: (() -> Void)? = nil

    @State private var isEditingSource = false
    @State private var draft = ""
    @State private var isHovered = false

    private var livePayload: KnowledgeRichBlockPayload? {
        KnowledgeRichBlockModel.parsePayload(info: block.infoString, body: draft)
    }

    var body: some View {
        let p = theme.palette
        Group {
            if isEditingSource && !readOnly {
                sourceEditorView
            } else {
                VStack(alignment: .leading, spacing: 4) {
                    renderedChromeBar
                    renderedCard
                        .overlay(
                            RoundedRectangle(cornerRadius: 10)
                                .stroke(hasActiveFindMatch ? p.accent : .clear, lineWidth: 2)
                                .allowsHitTesting(false)
                        )
                }
                .onHover { isHovered = $0 }
            }
        }
        .onChange(of: block.body) { _, next in
            if isEditingSource {
                draft = next
            }
        }
    }

    // MARK: - Rendered Header Strip

    private var renderedChromeBar: some View {
        let p = theme.palette
        let emphasized = isHovered || findMatchCount > 0 || block.payload.isInvalid
        return HStack(spacing: 6) {
            Image(systemName: block.payload.symbolName)
                .font(.system(size: 10, weight: .medium))
                .foregroundStyle(block.payload.isInvalid ? theme.swiftUIColor("pill-blocked-fg", fallback: .red) : p.tertiaryText)

            Text(block.infoString)
                .font(.system(size: max(10, theme.pointSize(.micro)), weight: .medium, design: .monospaced))
                .foregroundStyle(p.secondaryText)

            if findMatchCount > 0 {
                Text(findMatchCount == 1 ? "1 match" : "\(findMatchCount) matches")
                    .font(.system(size: max(10, theme.pointSize(.micro)), weight: .semibold))
                    .monospacedDigit()
                    .foregroundStyle(hasActiveFindMatch ? p.accent : p.secondaryText)
                    .padding(.horizontal, 6)
                    .padding(.vertical, 1)
                    .background(
                        hasActiveFindMatch ? p.accent.opacity(0.14) : p.surface,
                        in: Capsule()
                    )
                    .overlay(Capsule().stroke(hasActiveFindMatch ? p.accent.opacity(0.4) : p.border))
            }

            Spacer()

            if !readOnly {
                Button {
                    draft = block.body
                    isEditingSource = true
                } label: {
                    Label("Edit source", systemImage: "chevron.left.forwardslash.chevron.right")
                        .font(.system(size: theme.pointSize(.micro) + 1, weight: .medium))
                        .foregroundStyle(emphasized ? p.accent : p.tertiaryText)
                        .padding(.horizontal, 6)
                        .padding(.vertical, 2)
                        .background(
                            emphasized ? theme.swiftUIColor("accent-soft", fallback: p.selected).opacity(0.6) : .clear,
                            in: RoundedRectangle(cornerRadius: 5)
                        )
                }
                .buttonStyle(.plain)
                .help("Edit the raw ```\(block.tag) markdown block")
            }
        }
        .padding(.horizontal, 2)
        .opacity(emphasized ? 1.0 : 0.65)
        .animation(.easeOut(duration: 0.12), value: emphasized)
    }

    // MARK: - Rendered Card Dispatch

    @ViewBuilder
    private var renderedCard: some View {
        switch block.payload {
        case .richBlock(let rich):
            ChatRichBlockView(
                block: rich,
                env: .knowledge(ownerId: ownerId, index: segmentIndex, source: block.body)
            )
        case .embedded(let kind):
            EmbeddedBlockView(
                kind: kind,
                source: block.body,
                messageID: nil,
                info: block.infoString,
                index: segmentIndex
            )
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
            ChatTabsCardView(spec: spec, citations: [], onLinkWithAnchor: nil)
        case .details(let spec):
            ChatDetailsCardView(spec: spec, citations: [], onLinkWithAnchor: nil)
        case .base:
            InlineBaseBlockView(rawSpec: block.body)
        case .sheetRange:
            InlineSheetRangeBlockView(rawSpec: block.body)
        case .sheetChart:
            InlineSheetChartBlockView(rawSpec: block.body)
        case .invalid(let kind, let error):
            ChatInvalidBlockView(kind: kind, error: error, source: block.body)
        }
    }

    // MARK: - In-Place Source Editor

    private var sourceEditorView: some View {
        let p = theme.palette
        let parsed = livePayload
        let parseError = parsed?.errorMessage
        let lineCount = max(4, min(20, draft.split(omittingEmptySubsequences: false, whereSeparator: \.isNewline).count + 1))
        let editorHeight = CGFloat(lineCount) * 18 + 20

        return VStack(alignment: .leading, spacing: 0) {
            HStack(spacing: 8) {
                Image(systemName: block.payload.symbolName)
                    .font(.system(size: 11, weight: .medium))
                    .foregroundStyle(p.secondaryText)

                Text("```\(block.infoString)")
                    .font(.system(size: theme.pointSize(.small), weight: .semibold, design: .monospaced))
                    .foregroundStyle(p.text)

                if let parseError {
                    HStack(spacing: 4) {
                        Image(systemName: "exclamationmark.triangle.fill")
                            .font(.system(size: 10))
                        Text(parseError)
                            .lineLimit(1)
                    }
                    .font(.system(size: theme.pointSize(.micro)))
                    .foregroundStyle(theme.swiftUIColor("pill-blocked-fg", fallback: .red))
                } else {
                    HStack(spacing: 4) {
                        Image(systemName: "checkmark.circle.fill")
                            .font(.system(size: 10))
                        Text("Valid \(block.payload.displayName)")
                    }
                    .font(.system(size: theme.pointSize(.micro)))
                    .foregroundStyle(theme.swiftUIColor("pill-done-fg", fallback: .green))
                }

                Spacer()

                if let onDelete {
                    Button {
                        isEditingSource = false
                        onDelete()
                    } label: {
                        Image(systemName: "trash")
                            .font(.system(size: 11))
                            .foregroundStyle(p.tertiaryText)
                    }
                    .buttonStyle(.borderless)
                    .help("Remove this block from the page")
                }

                Button("Cancel") {
                    isEditingSource = false
                }
                .buttonStyle(.borderless)
                .font(.system(size: theme.pointSize(.small)))
                .foregroundStyle(p.secondaryText)
                .keyboardShortcut(.escape, modifiers: [])

                Button {
                    onApplySource(draft)
                    isEditingSource = false
                } label: {
                    Label("Apply", systemImage: "checkmark")
                        .font(.system(size: theme.pointSize(.small), weight: .semibold))
                        .foregroundStyle(p.accent)
                }
                .buttonStyle(.borderless)
                .keyboardShortcut(.return, modifiers: .command)
                .help("Apply changes and return to rendered card (⌘↩)")
            }
            .padding(.horizontal, 10)
            .padding(.vertical, 6)
            .background(theme.swiftUIColor("surface-sunken", fallback: p.surface))

            Divider().overlay(p.border)

            TextEditor(text: $draft)
                .font(.system(size: theme.pointSize(.small), design: .monospaced))
                .scrollContentBackground(.hidden)
                .padding(8)
                .frame(minHeight: editorHeight, maxHeight: 360)
                .background(p.surface)
        }
        .background(p.surface, in: RoundedRectangle(cornerRadius: 8))
        .overlay(RoundedRectangle(cornerRadius: 8).stroke(p.accent.opacity(0.6), lineWidth: 1))
    }
}
