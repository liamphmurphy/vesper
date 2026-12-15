import AppKit
import SwiftUI
import VesperCore

/// Places 2–3 suggested prompt cards in one equal-width, equal-height horizontal row whenever
/// the available width fits `minColumnWidth` per card, and falls back to full-width stacked rows
/// on narrow panes or single-item lists.
///
/// Inspects `proposal.width` directly rather than `ViewThatFits` (which tests unwrapped single-line
/// ideal widths and would always reject multi-column cards whenever a subtitle is long).
struct SuggestedPromptsGridLayout: Layout {
    var forceStacked: Bool = false
    var minColumnWidth: CGFloat = 195
    var horizontalSpacing: CGFloat = 10
    var verticalSpacing: CGFloat = 8

    private struct Plan {
        let horizontal: Bool
        let columnWidth: CGFloat
        let itemHeights: [CGFloat]
        let totalSize: CGSize
    }

    private func computePlan(proposal: ProposedViewSize, subviews: Subviews) -> Plan {
        let count = subviews.count
        guard count > 0 else {
            return Plan(horizontal: false, columnWidth: 0, itemHeights: [], totalSize: .zero)
        }
        let availableWidth = proposal.width ?? .infinity
        let minHorizontalWidth = CGFloat(count) * minColumnWidth + CGFloat(max(0, count - 1)) * horizontalSpacing
        let useHorizontal = !forceStacked && count > 1 && availableWidth.isFinite && availableWidth >= minHorizontalWidth

        if useHorizontal {
            let colWidth = max(1, (availableWidth - CGFloat(count - 1) * horizontalSpacing) / CGFloat(count))
            let colProposal = ProposedViewSize(width: colWidth, height: nil)
            let heights = subviews.map { $0.sizeThatFits(colProposal).height }
            let maxHeight = heights.max() ?? 0
            return Plan(
                horizontal: true,
                columnWidth: colWidth,
                itemHeights: Array(repeating: maxHeight, count: count),
                totalSize: CGSize(width: availableWidth, height: maxHeight)
            )
        } else {
            let itemProposal = ProposedViewSize(width: availableWidth.isFinite ? availableWidth : nil, height: nil)
            let sizes = subviews.map { $0.sizeThatFits(itemProposal) }
            let resolvedWidth = availableWidth.isFinite ? availableWidth : (sizes.map(\.width).max() ?? 0)
            let heights = sizes.map(\.height)
            let totalHeight = heights.reduce(0, +) + CGFloat(max(0, count - 1)) * verticalSpacing
            return Plan(
                horizontal: false,
                columnWidth: resolvedWidth,
                itemHeights: heights,
                totalSize: CGSize(width: resolvedWidth, height: totalHeight)
            )
        }
    }

    func sizeThatFits(proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) -> CGSize {
        computePlan(proposal: proposal, subviews: subviews).totalSize
    }

    func placeSubviews(in bounds: CGRect, proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) {
        let plan = computePlan(proposal: ProposedViewSize(width: bounds.width, height: proposal.height), subviews: subviews)
        if plan.horizontal {
            var x = bounds.minX
            for (idx, subview) in subviews.enumerated() {
                let height = plan.itemHeights[idx]
                subview.place(
                    at: CGPoint(x: x, y: bounds.minY),
                    anchor: .topLeading,
                    proposal: ProposedViewSize(width: plan.columnWidth, height: height)
                )
                x += plan.columnWidth + horizontalSpacing
            }
        } else {
            var y = bounds.minY
            for (idx, subview) in subviews.enumerated() {
                let height = plan.itemHeights[idx]
                subview.place(
                    at: CGPoint(x: bounds.minX, y: y),
                    anchor: .topLeading,
                    proposal: ProposedViewSize(width: bounds.width, height: height)
                )
                y += height + verticalSpacing
            }
        }
    }
}

/// Follow-up prompt suggestion rail pinned at the bottom of the latest idle assistant reply inside
/// `ChatTranscriptView`. Stays anchored at the end of the chat transcript (never chases the user
/// up the viewport while scrolling), scales with Vesper's shared Appearance text sizes, and vanishes
/// immediately once the user replies or dismisses it.
struct ChatSuggestedPromptsRailView: View {
    @Environment(\.vesperTheme) private var theme
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    let items: [API.ChatSuggestedPrompt]
    let clickAction: ChatSuggestedPromptsPreference.ClickAction
    let docked: Bool
    let disabled: Bool
    let onSend: @MainActor (API.ChatSuggestedPrompt) -> Void
    let onPrefill: @MainActor (API.ChatSuggestedPrompt) -> Void
    let onDismiss: @MainActor () -> Void

    @State private var isDismissHovered = false

    private var textScale: Double {
        ChatSuggestedPromptsTypography.effectiveScale(for: theme)
    }

    var body: some View {
        let p = theme.palette
        let scale = textScale
        let compactRow = docked || items.count == 1
        let minColWidth = CGFloat(ChatSuggestedPromptsTypography.minColumnWidth(scale: scale))

        ViewThatFits(in: .horizontal) {
            HStack(spacing: 7) {
                ForEach(Array(items.enumerated()), id: \.offset) { index, item in
                    Button {
                        if (clickAction == .send) != NSEvent.modifierFlags.contains(.option) {
                            onSend(item)
                        } else {
                            onPrefill(item)
                        }
                    } label: {
                        Text(item.label)
                            .padding(.horizontal, 12)
                            .frame(minHeight: 30)
                            .background(p.surface, in: Capsule())
                            .overlay(Capsule().stroke(p.border))
                            .contentShape(Capsule())
                    }
                    .disabled(disabled)
                    .help(item.prompt + (clickAction == .send ? "\nOption-click to edit" : "\nOption-click to send"))
                    .accessibilityIdentifier("suggested-prompt-card-\(index)")
                    .contextMenu {
                        Button("Edit in composer") { onPrefill(item) }
                        Button("Send now") { onSend(item) }
                    }
                }
                Button(action: onDismiss) {
                    Image(systemName: "xmark")
                        .frame(width: 32, height: 30)
                        .overlay(Capsule().stroke(p.border))
                        .contentShape(Capsule())
                }
                .accessibilityLabel("Hide suggested prompts")
                .help("Hide suggested prompts for this reply")
            }
            .buttonStyle(.plain)
            .foregroundStyle(p.secondaryText)
            .font(.system(size: ChatSuggestedPromptsTypography.titleFontSize(scale: scale, compact: true)))
            .fixedSize()

            // Full prompts remain readable in small panes and at large text sizes.
            VStack(alignment: .leading, spacing: compactRow ? 8 : 10) {
                Rectangle()
                    .fill(p.rowBorder.opacity(theme.mode == .dark ? 0.55 : 0.7))
                    .frame(height: 1)

                headerRow(p: p, scale: scale)

                SuggestedPromptsGridLayout(
                    forceStacked: compactRow,
                    minColumnWidth: minColWidth,
                    horizontalSpacing: 10,
                    verticalSpacing: compactRow ? 7 : 8
                ) {
                    ForEach(Array(items.enumerated()), id: \.offset) { index, item in
                        SuggestedPromptCardView(
                            item: item,
                            clickAction: clickAction,
                            compactRow: compactRow,
                            scale: scale,
                            disabled: disabled,
                            reduceMotion: reduceMotion,
                            onSend: { onSend(item) },
                            onPrefill: { onPrefill(item) }
                        )
                        .accessibilityIdentifier("suggested-prompt-card-\(index)")
                    }
                }
            }
            .padding(.top, 6)
        }
        .accessibilityElement(children: .contain)
        .accessibilityLabel("Suggested follow-up prompts (\(items.count))")
    }

    private func headerRow(p: NativePalette, scale: Double) -> some View {
        let headerSize = ChatSuggestedPromptsTypography.headerFontSize(scale: scale)
        let iconSize = max(10.0, headerSize - 0.5)

        return HStack(spacing: 6) {
            Image(systemName: "sparkles")
                .font(.system(size: iconSize, weight: .semibold))
                .foregroundStyle(p.accent)

            Text("Suggested next")
                .font(.system(size: headerSize, weight: .semibold))
                .foregroundStyle(p.secondaryText)

            Spacer(minLength: 8)

            Button(action: onDismiss) {
                HStack(spacing: 4) {
                    Image(systemName: "xmark")
                        .font(.system(size: max(8.5, headerSize - 2.5), weight: .semibold))
                    Text("Hide")
                }
                .font(.system(size: headerSize, weight: .medium))
                .foregroundStyle(isDismissHovered ? p.secondaryText : p.tertiaryText)
                .padding(.horizontal, 7)
                .padding(.vertical, 3)
                .background(isDismissHovered ? p.hover : .clear, in: Capsule())
                .contentShape(Capsule())
            }
            .buttonStyle(.plain)
            .onHover { hovering in
                withAnimation(reduceMotion ? nil : .easeOut(duration: 0.12)) {
                    isDismissHovered = hovering
                }
            }
            .help("Hide suggested prompts for this reply")
            .accessibilityLabel("Hide suggested prompts")
        }
        .padding(.horizontal, 2)
    }
}

/// Leaf card view so pointer hover only re-renders the hovered card rather than the transcript.
private struct SuggestedPromptCardView: View {
    @Environment(\.vesperTheme) private var theme

    let item: API.ChatSuggestedPrompt
    let clickAction: ChatSuggestedPromptsPreference.ClickAction
    let compactRow: Bool
    let scale: Double
    let disabled: Bool
    let reduceMotion: Bool
    let onSend: @MainActor () -> Void
    let onPrefill: @MainActor () -> Void

    @State private var isHovered = false

    private var subtitle: String? {
        ChatSuggestedPromptsLogic.subtitlePreview(for: item)
    }

    var body: some View {
        let p = theme.palette
        let raisedSurface = theme.swiftUIColor("surface-raised", fallback: p.surface)
        let accentSoft = theme.swiftUIColor("accent-soft", fallback: p.selected)
        let onAccent = theme.swiftUIColor("text-on-accent", fallback: .white)
        let cornerRadius: CGFloat = compactRow ? 11 : 13
        let hoverBorder = p.accent.opacity(theme.mode == .dark ? 0.62 : 0.50)
        let restBorder = p.border.opacity(theme.mode == .dark ? 0.85 : 0.90)
        let hoverTint = p.accent.opacity(theme.mode == .dark ? 0.10 : 0.06)
        let topHighlight = Color.white.opacity(theme.mode == .dark ? (isHovered ? 0.07 : 0.04) : 0.55)
        let cardShadow = isHovered
            ? p.accent.opacity(theme.mode == .dark ? 0.16 : 0.11)
            : Color.black.opacity(theme.mode == .dark ? 0.18 : 0.05)

        Group {
            if compactRow {
                compactRowContent(p: p, accentSoft: accentSoft, onAccent: onAccent)
            } else {
                multiColumnCardContent(p: p, accentSoft: accentSoft, onAccent: onAccent)
            }
        }
        .padding(.horizontal, compactRow ? 12 : 14)
        .padding(.vertical, compactRow ? 10 : 12)
        .frame(maxWidth: .infinity, maxHeight: compactRow ? nil : .infinity, alignment: .topLeading)
        .background {
            ZStack {
                RoundedRectangle(cornerRadius: cornerRadius, style: .continuous)
                    .fill(raisedSurface)
                if isHovered {
                    RoundedRectangle(cornerRadius: cornerRadius, style: .continuous)
                        .fill(hoverTint)
                }
                RoundedRectangle(cornerRadius: cornerRadius, style: .continuous)
                    .fill(
                        LinearGradient(
                            colors: [topHighlight, .clear],
                            startPoint: .top,
                            endPoint: .center
                        )
                    )
            }
            .shadow(color: cardShadow, radius: isHovered ? 10 : 5, y: isHovered ? 3 : 2)
        }
        .overlay(
            RoundedRectangle(cornerRadius: cornerRadius, style: .continuous)
                .strokeBorder(isHovered ? hoverBorder : restBorder, lineWidth: isHovered ? 1.25 : 1)
        )
        .contentShape(RoundedRectangle(cornerRadius: cornerRadius, style: .continuous))
        .offset(y: (isHovered && !reduceMotion && !disabled) ? -1.5 : 0)
        .opacity(disabled ? 0.6 : 1)
        .onHover { hovering in
            withAnimation(reduceMotion ? nil : .easeOut(duration: 0.14)) {
                isHovered = hovering
            }
        }
        .onTapGesture {
            guard !disabled else { return }
            let optionHeld = NSEvent.modifierFlags.contains(.option)
            let shouldSend = (clickAction == .send) != optionHeld
            if shouldSend {
                onSend()
            } else {
                onPrefill()
            }
        }
        .help(cardTooltip)
        .accessibilityElement(children: .combine)
        .accessibilityAddTraits(.isButton)
        .accessibilityLabel(item.label)
        .accessibilityHint(clickAction == .send
            ? "Click to send prompt, Option-click to edit in composer"
            : "Click to edit in composer, Option-click to send immediately")
    }

    private func multiColumnCardContent(p: NativePalette, accentSoft: Color, onAccent: Color) -> some View {
        let titleSize = ChatSuggestedPromptsTypography.titleFontSize(scale: scale, compact: false)
        let subtitleSize = ChatSuggestedPromptsTypography.subtitleFontSize(scale: scale, compact: false)
        let actionLabelSize = ChatSuggestedPromptsTypography.actionLabelFontSize(scale: scale)

        return VStack(alignment: .leading, spacing: 5) {
            Text(item.label)
                .font(.system(size: titleSize, weight: .semibold))
                .foregroundStyle(p.text)
                .lineSpacing(1.5)
                .lineLimit(2)
                .truncationMode(.tail)
                .fixedSize(horizontal: false, vertical: true)
                .frame(maxWidth: .infinity, alignment: .leading)

            if let subtitle {
                Text(subtitle)
                    .font(.system(size: subtitleSize))
                    .foregroundStyle(isHovered ? p.text.opacity(0.84) : p.secondaryText)
                    .lineSpacing(1.5)
                    .lineLimit(2)
                    .truncationMode(.tail)
                    .fixedSize(horizontal: false, vertical: true)
                    .frame(maxWidth: .infinity, alignment: .leading)
            }

            Spacer(minLength: 8)

            HStack(alignment: .center, spacing: 6) {
                secondaryActionPill(p: p, fontSize: actionLabelSize)
                    .opacity(isHovered && !disabled ? 1 : 0)
                    .allowsHitTesting(isHovered && !disabled)

                Spacer(minLength: 4)

                primaryActionBadge(p: p, accentSoft: accentSoft, onAccent: onAccent)
            }
        }
    }

    private func compactRowContent(p: NativePalette, accentSoft: Color, onAccent: Color) -> some View {
        let titleSize = ChatSuggestedPromptsTypography.titleFontSize(scale: scale, compact: true)
        let subtitleSize = ChatSuggestedPromptsTypography.subtitleFontSize(scale: scale, compact: true)
        let badgeSize = CGFloat(ChatSuggestedPromptsTypography.actionBadgeSize(scale: scale))
        let iconSize = ChatSuggestedPromptsTypography.iconFontSize(scale: scale)
        let secondaryIsPrefill = clickAction == .send

        return HStack(alignment: .center, spacing: 10) {
            VStack(alignment: .leading, spacing: 3) {
                Text(item.label)
                    .font(.system(size: titleSize, weight: .semibold))
                    .foregroundStyle(p.text)
                    .lineSpacing(1)
                    .lineLimit(2)
                    .truncationMode(.tail)
                    .fixedSize(horizontal: false, vertical: true)
                    .frame(maxWidth: .infinity, alignment: .leading)

                if let subtitle {
                    Text(subtitle)
                        .font(.system(size: subtitleSize))
                        .foregroundStyle(isHovered ? p.text.opacity(0.84) : p.secondaryText)
                        .lineLimit(2)
                        .truncationMode(.tail)
                        .fixedSize(horizontal: false, vertical: true)
                        .frame(maxWidth: .infinity, alignment: .leading)
                }
            }

            HStack(spacing: 6) {
                Button {
                    guard !disabled else { return }
                    if secondaryIsPrefill { onPrefill() } else { onSend() }
                } label: {
                    Image(systemName: secondaryIsPrefill ? "pencil" : "arrow.up")
                        .font(.system(size: iconSize, weight: .semibold))
                        .foregroundStyle(p.secondaryText)
                        .frame(width: badgeSize, height: badgeSize)
                        .background(p.surface, in: Circle())
                        .overlay(Circle().stroke(p.border, lineWidth: 0.75))
                }
                .buttonStyle(.plain)
                .help(secondaryIsPrefill ? "Edit prompt in composer" : "Send prompt now")
                .accessibilityLabel(secondaryIsPrefill ? "Edit \"\(item.label)\" in composer" : "Send \"\(item.label)\"")
                .opacity(isHovered && !disabled ? 1 : 0)
                .allowsHitTesting(isHovered && !disabled)

                primaryActionBadge(p: p, accentSoft: accentSoft, onAccent: onAccent)
            }
        }
    }

    private func secondaryActionPill(p: NativePalette, fontSize: Double) -> some View {
        let secondaryIsPrefill = clickAction == .send
        return Button {
            guard !disabled else { return }
            if secondaryIsPrefill { onPrefill() } else { onSend() }
        } label: {
            HStack(spacing: 4) {
                Image(systemName: secondaryIsPrefill ? "pencil" : "arrow.up")
                    .font(.system(size: max(9.5, fontSize - 1), weight: .semibold))
                Text(secondaryIsPrefill ? "Edit" : "Send")
                    .font(.system(size: fontSize, weight: .medium))
            }
            .foregroundStyle(p.secondaryText)
            .padding(.horizontal, 8)
            .padding(.vertical, 4)
            .background(p.surface.opacity(0.9), in: Capsule())
            .overlay(Capsule().stroke(p.border.opacity(0.85), lineWidth: 0.75))
            .contentShape(Capsule())
        }
        .buttonStyle(.plain)
        .help(secondaryIsPrefill ? "Stage prompt in composer to edit" : "Send prompt immediately")
        .accessibilityLabel(secondaryIsPrefill ? "Edit \"\(item.label)\" in composer" : "Send \"\(item.label)\"")
    }

    private func primaryActionBadge(p: NativePalette, accentSoft: Color, onAccent: Color) -> some View {
        let badgeSize = CGFloat(ChatSuggestedPromptsTypography.actionBadgeSize(scale: scale))
        let iconSize = ChatSuggestedPromptsTypography.iconFontSize(scale: scale)
        let primaryIsSend = clickAction == .send

        return Button {
            guard !disabled else { return }
            if primaryIsSend { onSend() } else { onPrefill() }
        } label: {
            Image(systemName: primaryIsSend ? "arrow.up" : "pencil")
                .font(.system(size: iconSize, weight: .bold))
                .foregroundStyle(isHovered ? onAccent : p.accent)
                .frame(width: badgeSize, height: badgeSize)
                .background(
                    isHovered ? p.accent : accentSoft,
                    in: Circle()
                )
                .overlay(
                    Circle().stroke(
                        isHovered ? Color.clear : p.accent.opacity(theme.mode == .dark ? 0.30 : 0.22),
                        lineWidth: 0.75
                    )
                )
                .scaleEffect((isHovered && !reduceMotion) ? 1.05 : 1.0)
        }
        .buttonStyle(.plain)
        .help(primaryIsSend ? "Send prompt now" : "Edit prompt in composer")
        .accessibilityLabel(primaryIsSend ? "Send \"\(item.label)\"" : "Edit \"\(item.label)\" in composer")
    }

    private var cardTooltip: String {
        let hint = clickAction == .send
            ? "Click to send · Option-click to edit"
            : "Click to edit · Option-click to send"
        return "\(item.prompt)\n\n\(hint)"
    }
}
