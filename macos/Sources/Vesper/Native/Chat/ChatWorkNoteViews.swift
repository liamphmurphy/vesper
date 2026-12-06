import SwiftUI
import VesperCore

// MARK: - Work notes
//
// What a persona says between tool calls while it works ("On it, let me reproduce this
// first") is a work note, not its answer. Notes keep the reply's font and text column but draw
// in secondary ink on a thin rail in the avatar gutter, so a line that turns out to be the
// reply only loses its rail and colour: it never moves. `ChatWorkNoteLogic` decides which is
// which, live (`ChatLiveStreamCanvasView`) and once stored (`ChatTranscriptView`).

/// The rail beside a work note, drawn in the gap between the avatar and the text column.
struct ChatWorkNoteRail: ViewModifier {
    @Environment(\.vesperTheme) private var theme

    let isNote: Bool
    var tag: ChatIntentTag?
    /// The note is still streaming: its rail takes the accent, so the newest note stands out.
    var live = false
    /// Gap between the avatar and the text column, which the rail is centred in.
    let gutter: CGFloat
    /// How far the rail reaches up to join the note above it (the stack's spacing).
    var joinsAbove: CGFloat = 0

    func body(content: Content) -> some View {
        content.overlay(alignment: .leading) {
            if isNote {
                Capsule()
                    .fill(railColor)
                    .frame(width: 2)
                    .padding(.top, -joinsAbove)
                    .offset(x: -(gutter / 2) - 1)
                    .accessibilityHidden(true)
            }
        }
    }

    private var railColor: Color {
        let p = theme.palette
        if let tag { return ChatWorkNoteTagPill.color(for: tag, theme: theme) }
        return live ? p.accent.opacity(0.55) : theme.swiftUIColor("border-strong", fallback: p.border)
    }
}

extension View {
    func chatWorkNoteRail(
        _ isNote: Bool,
        tag: ChatIntentTag? = nil,
        live: Bool = false,
        gutter: CGFloat,
        joinsAbove: CGFloat = 0
    ) -> some View {
        modifier(ChatWorkNoteRail(isNote: isNote, tag: tag, live: live, gutter: gutter, joinsAbove: joinsAbove))
    }
}

/// The `New approach` / `Surprise` pill that leads a tagged note in place of its prefix.
struct ChatWorkNoteTagPill: View {
    @Environment(\.vesperTheme) private var theme

    let tag: ChatIntentTag

    static func color(for tag: ChatIntentTag, theme: ThemeTokens) -> Color {
        switch tag {
        case .approach: theme.palette.accent
        case .surprise: theme.swiftUIColor("state-progress", fallback: .orange)
        }
    }

    var body: some View {
        let color = Self.color(for: tag, theme: theme)
        let (label, icon) = switch tag {
        case .approach: ("New approach", "arrow.triangle.branch")
        case .surprise: ("Surprise", "sparkles")
        }
        HStack(spacing: 3) {
            Image(systemName: icon)
                .font(.system(size: 8.5, weight: .semibold))
            Text(label)
                .font(.system(size: theme.pointSize(.micro), weight: .semibold))
        }
        .foregroundStyle(color)
        .padding(.horizontal, 6)
        .padding(.vertical, 2)
        .background(color.opacity(0.14), in: Capsule())
        .fixedSize()
    }
}
