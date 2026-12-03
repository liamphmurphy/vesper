import AppKit
import SwiftUI
import VesperCore

/// Option C composer-docked follow-up suggestion rail anchored directly above `ChatComposerView`.
/// Keeps the transcript untouched, auto-hides once the user starts typing, and adapts between
/// equal-width horizontal cards in full chats and compact stacked rows in narrow docked side chats.
struct ChatSuggestedPromptsRailView: View {
    @Environment(\.vesperTheme) private var theme

    let items: [API.ChatSuggestedPrompt]
    let clickAction: ChatSuggestedPromptsPreference.ClickAction
    let docked: Bool
    let disabled: Bool
    let onSend: @MainActor (API.ChatSuggestedPrompt) -> Void
    let onPrefill: @MainActor (API.ChatSuggestedPrompt) -> Void
    let onDismiss: @MainActor () -> Void

    var body: some View {
        let p = theme.palette
        VStack(alignment: .leading, spacing: 6) {
            headerRow(p: p)

            if docked || items.count == 1 {
                stackedCards(compact: docked)
            } else {
                ViewThatFits(in: .horizontal) {
                    HStack(alignment: .top, spacing: 8) {
                        ForEach(Array(items.enumerated()), id: \.offset) { _, item in
                            SuggestedPromptCardView(
                                item: item,
                                clickAction: clickAction,
                                compact: false,
                                disabled: disabled,
                                onSend: { onSend(item) },
                                onPrefill: { onPrefill(item) }
                            )
                            .frame(minWidth: 160, maxWidth: .infinity, alignment: .leading)
                        }
                    }

                    stackedCards(compact: true)
                }
            }
        }
        .accessibilityElement(children: .contain)
        .accessibilityLabel("Suggested follow-up prompts (\(items.count))")
    }

    private func stackedCards(compact: Bool) -> some View {
        VStack(alignment: .leading, spacing: 6) {
            ForEach(Array(items.enumerated()), id: \.offset) { _, item in
                SuggestedPromptCardView(
                    item: item,
                    clickAction: clickAction,
                    compact: compact,
                    disabled: disabled,
                    onSend: { onSend(item) },
                    onPrefill: { onPrefill(item) }
                )
            }
        }
    }

    private func headerRow(p: NativePalette) -> some View {
        HStack(spacing: 5) {
            Image(systemName: "sparkles")
                .font(.system(size: 10, weight: .semibold))
                .foregroundStyle(p.accent)

            Text("Suggested next")
                .font(.system(size: theme.pointSize(.micro), weight: .semibold))
                .foregroundStyle(p.secondaryText)

            if !docked {
                Text("· hides as you type")
                    .font(.system(size: theme.pointSize(.micro)))
                    .foregroundStyle(p.tertiaryText)
                    .lineLimit(1)
            }

            Spacer(minLength: 8)

            Button(action: onDismiss) {
                HStack(spacing: 3) {
                    Text("Hide")
                    Image(systemName: "chevron.down")
                        .font(.system(size: 8.5, weight: .semibold))
                }
                .font(.system(size: theme.pointSize(.micro)))
                .foregroundStyle(p.tertiaryText)
                .padding(.horizontal, 5)
                .padding(.vertical, 2)
                .contentShape(RoundedRectangle(cornerRadius: 4))
            }
            .buttonStyle(.plain)
            .help("Hide suggested prompts for this reply")
            .accessibilityLabel("Hide suggested prompts")
        }
        .padding(.horizontal, 2)
    }
}

/// Leaf card view so pointer hover only re-renders the hovered card rather than the full composer.
private struct SuggestedPromptCardView: View {
    @Environment(\.vesperTheme) private var theme

    let item: API.ChatSuggestedPrompt
    let clickAction: ChatSuggestedPromptsPreference.ClickAction
    let compact: Bool
    let disabled: Bool
    let onSend: @MainActor () -> Void
    let onPrefill: @MainActor () -> Void

    @State private var isHovered = false

    private var subtitle: String? {
        ChatSuggestedPromptsLogic.subtitlePreview(for: item)
    }

    var body: some View {
        let p = theme.palette
        let accentStroke = p.accent.opacity(theme.mode == .dark ? 0.60 : 0.50)
        let onAccent = theme.swiftUIColor("text-on-accent", fallback: .white)
        let hoverSecondaryBg = theme.swiftUIColor("surface-raised", fallback: p.hover)

        VStack(alignment: .leading, spacing: compact ? 2 : 4) {
            HStack(alignment: .center, spacing: 6) {
                Text(item.label)
                    .font(.system(
                        size: theme.pointSize(compact ? .micro : .small),
                        weight: isHovered ? .semibold : .medium
                    ))
                    .foregroundStyle(isHovered ? p.text : theme.swiftUIColor("text-2", fallback: p.text))
                    .lineLimit(1)
                    .truncationMode(.tail)
                    .frame(maxWidth: .infinity, alignment: .leading)

                if isHovered && !disabled {
                    HStack(spacing: 4) {
                        Button {
                            onPrefill()
                        } label: {
                            Image(systemName: "pencil")
                                .font(.system(size: 9.5, weight: .semibold))
                                .foregroundStyle(clickAction == .prefill ? onAccent : p.secondaryText)
                                .frame(width: 20, height: 20)
                                .background(
                                    clickAction == .prefill ? p.accent : hoverSecondaryBg,
                                    in: Circle()
                                )
                                .overlay(
                                    Circle().stroke(
                                        clickAction == .prefill ? Color.clear : p.border,
                                        lineWidth: 0.75
                                    )
                                )
                        }
                        .buttonStyle(.plain)
                        .help("Edit prompt in composer")
                        .accessibilityLabel("Edit \"\(item.label)\" in composer")

                        Button {
                            onSend()
                        } label: {
                            Image(systemName: "arrow.up")
                                .font(.system(size: 9.5, weight: .bold))
                                .foregroundStyle(clickAction == .send ? onAccent : p.secondaryText)
                                .frame(width: 20, height: 20)
                                .background(
                                    clickAction == .send ? p.accent : hoverSecondaryBg,
                                    in: Circle()
                                )
                                .overlay(
                                    Circle().stroke(
                                        clickAction == .send ? Color.clear : p.border,
                                        lineWidth: 0.75
                                    )
                                )
                        }
                        .buttonStyle(.plain)
                        .help("Send prompt now")
                        .accessibilityLabel("Send \"\(item.label)\"")
                    }
                    .transition(.opacity)
                } else {
                    Image(systemName: clickAction == .send ? "arrow.up" : "pencil")
                        .font(.system(size: 9.5, weight: .medium))
                        .foregroundStyle(p.tertiaryText)
                        .frame(width: 16, height: 20)
                }
            }

            if let subtitle {
                Text(subtitle)
                    .font(.system(size: theme.pointSize(.micro)))
                    .foregroundStyle(isHovered ? p.secondaryText : p.tertiaryText)
                    .lineLimit(1)
                    .truncationMode(.tail)
                    .frame(maxWidth: .infinity, alignment: .leading)
            }
        }
        .padding(.horizontal, compact ? 10 : 12)
        .padding(.vertical, compact ? 7 : 9)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(isHovered ? p.selected : p.surface, in: RoundedRectangle(cornerRadius: compact ? 9 : 11))
        .overlay(
            RoundedRectangle(cornerRadius: compact ? 9 : 11)
                .stroke(isHovered ? accentStroke : p.border, lineWidth: isHovered ? 1.2 : 1)
        )
        .contentShape(RoundedRectangle(cornerRadius: compact ? 9 : 11))
        .opacity(disabled ? 0.6 : 1)
        .onHover { hovering in
            withAnimation(.easeOut(duration: 0.12)) {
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

    private var cardTooltip: String {
        let hint = clickAction == .send
            ? "Click to send · Option-click to edit"
            : "Click to edit · Option-click to send"
        return "\(item.prompt)\n\n\(hint)"
    }
}
