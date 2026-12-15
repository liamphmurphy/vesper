import SwiftUI
import VesperCore

/// Layout role tag for each control in `ChatComposerView.controlsBar`.
struct ChatComposerControlGroupKey: LayoutValueKey {
    static let defaultValue: ChatComposerControlsLayoutLogic.ControlGroup = .leadingTool
}

/// Width-aware toolbar layout for `ChatComposerView.controlsBar`.
/// Keeps a single left/right split row at wide chat widths and wraps into semantic rows
/// strictly within the proposed width for narrow right-rail side chats and popped-out panels.
struct ChatComposerControlsLayout: Layout {
    var spacing: CGFloat = 6
    var rowSpacing: CGFloat = 6
    var minGap: CGFloat = 8

    func sizeThatFits(
        proposal: ProposedViewSize,
        subviews: Subviews,
        cache: inout ()
    ) -> CGSize {
        let result = compute(proposal: proposal, subviews: subviews)
        return CGSize(width: result.width, height: result.height)
    }

    func placeSubviews(
        in bounds: CGRect,
        proposal: ProposedViewSize,
        subviews: Subviews,
        cache: inout ()
    ) {
        let result = compute(
            proposal: ProposedViewSize(width: bounds.width, height: bounds.height),
            subviews: subviews
        )
        for (idx, subview) in subviews.enumerated() where idx < result.frames.count {
            let f = result.frames[idx]
            subview.place(
                at: CGPoint(x: bounds.minX + f.x, y: bounds.minY + f.y),
                anchor: .topLeading,
                proposal: ProposedViewSize(width: f.width, height: f.height)
            )
        }
    }

    private func compute(proposal: ProposedViewSize, subviews: Subviews) -> ChatComposerControlsLayoutLogic.Result {
        let items = subviews.map { subview -> ChatComposerControlsLayoutLogic.Item in
            let ideal = subview.sizeThatFits(.unspecified)
            return ChatComposerControlsLayoutLogic.Item(
                group: subview[ChatComposerControlGroupKey.self],
                width: Double(ideal.width),
                height: Double(ideal.height)
            )
        }
        return ccChatComposerControlsLayout(
            items: items,
            availableWidth: proposal.width.map(Double.init),
            spacing: Double(spacing),
            rowSpacing: Double(rowSpacing),
            minGap: Double(minGap)
        )
    }
}

/// Borderless-at-rest pill modifier for composer controls: reveals `p.hover` on pointer hover
/// and reserves tinted fills + accent stroke for active states (e.g. Research mode).
struct ChatComposerGhostPill: ViewModifier {
    @Environment(\.vesperTheme) private var theme
    let active: Bool
    @State private var isHovered = false

    func body(content: Content) -> some View {
        let p = theme.palette
        content
            .background(
                (active ? p.selected : (isHovered ? p.hover : Color.clear)),
                in: Capsule()
            )
            .overlay(
                Capsule().stroke(active ? p.accent.opacity(0.5) : Color.clear)
            )
            .contentShape(Capsule())
            .onHover { isHovered = $0 }
    }
}

/// Primary composer submit button tinted to match the active send mode (matches web `SendButton` tones).
struct ChatSendButtonStyle: ButtonStyle {
    @Environment(\.vesperTheme) private var theme
    @Environment(\.isEnabled) private var isEnabled
    let mode: ChatSendMode
    var circular = false

    static func colors(for mode: ChatSendMode, theme: ThemeTokens) -> (fg: Color, bg: Color) {
        let p = theme.palette
        return switch mode {
        case .send, .queue:
            (theme.swiftUIColor("text-on-accent", fallback: .white), p.accent)
        case .steer:
            (theme.swiftUIColor("text-on-accent", fallback: .white), theme.swiftUIColor("state-done", fallback: .green))
        case .aside:
            (theme.swiftUIColor("text-on-accent", fallback: .white), theme.swiftUIColor("state-review", fallback: .blue))
        case .interrupt:
            (theme.swiftUIColor("approve-fg", fallback: .white), theme.swiftUIColor("state-human", fallback: .orange))
        }
    }

    func makeBody(configuration: Configuration) -> some View {
        let (fg, bg) = Self.colors(for: mode, theme: theme)
        return configuration.label
            .font(.system(size: theme.pointSize(.body), weight: .medium))
            .foregroundStyle(fg)
            .padding(.horizontal, circular ? 0 : 10)
            .frame(minWidth: circular ? 36 : nil, minHeight: circular ? 36 : 28)
            .background(bg.opacity(configuration.isPressed ? 0.85 : 1), in: RoundedRectangle(cornerRadius: circular ? 18 : 7))
            .opacity(isEnabled ? 1 : 0.5)
            .contentShape(Rectangle())
    }
}
