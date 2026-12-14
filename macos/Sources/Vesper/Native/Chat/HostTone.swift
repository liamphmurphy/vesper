import SwiftUI
import VesperCore

/// Amber: the colour of host access (the person's own machine) everywhere it shows.
enum HostTone {
    static func text(_ theme: ThemeTokens) -> Color {
        theme.mode == .dark ? Color(.sRGB, red: 0.99, green: 0.74, blue: 0.42, opacity: 1) : Color(.sRGB, red: 0.604, green: 0.204, blue: 0.071, opacity: 1)
    }
    static func fill(_ theme: ThemeTokens) -> Color {
        theme.mode == .dark ? Color(.sRGB, red: 0.96, green: 0.65, blue: 0.20, opacity: 0.14) : Color(.sRGB, red: 1, green: 0.957, blue: 0.898, opacity: 1)
    }
    static func stroke(_ theme: ThemeTokens) -> Color {
        theme.mode == .dark ? Color(.sRGB, red: 0.96, green: 0.65, blue: 0.20, opacity: 0.38) : Color(.sRGB, red: 0.961, green: 0.788, blue: 0.545, opacity: 1)
    }
}

/// Small "HOST" capsule after a speaker name.
struct HostBadgeView: View {
    @Environment(\.vesperTheme) private var theme
    /// The turn ran in the sandboxed host: "SANDBOXED" instead of "HOST".
    var contained: Bool = false
    var body: some View {
        HStack(spacing: 3) {
            Image(systemName: contained ? "lock.shield" : "laptopcomputer").font(.system(size: 8.5, weight: .semibold))
            Text(contained ? "SANDBOXED" : "HOST").font(.system(size: 9.5, weight: .bold)).tracking(0.4)
        }
        .foregroundStyle(HostTone.text(theme))
        .padding(.horizontal, 6)
        .padding(.vertical, 2)
        .background(HostTone.fill(theme), in: Capsule())
        .overlay(Capsule().stroke(HostTone.stroke(theme), lineWidth: 1))
        .help(contained ? "This turn ran in a sandbox on your machine" : "This turn ran on your machine")
    }
}

/// Centered transcript marker chip for execution switches.
struct ChatExecutionMarkerChip: View {
    @Environment(\.vesperTheme) private var theme
    let text: String
    let kind: ChatExecutionDisplay.MarkerKind

    var body: some View {
        let p = theme.palette
        let host = kind == .host || kind == .contained
        HStack(spacing: 5) {
            Image(systemName: host ? (kind == .contained ? "lock.shield" : "laptopcomputer") : (kind == .refused ? "lock" : "shield"))
                .font(.system(size: 10, weight: .medium))
            Text(text).font(.system(size: theme.pointSize(.micro), weight: .medium))
        }
        .foregroundStyle(host ? HostTone.text(theme) : p.secondaryText)
        .padding(.horizontal, 10)
        .padding(.vertical, 4)
        .background(host ? HostTone.fill(theme) : p.surface, in: Capsule())
        .overlay(Capsule().stroke(host ? HostTone.stroke(theme) : p.border, lineWidth: 1))
        .frame(maxWidth: .infinity)
        .padding(.vertical, 4)
    }
}
