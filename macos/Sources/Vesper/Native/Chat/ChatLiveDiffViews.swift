import SwiftUI
import VesperCore

// MARK: - Shared pieces

/// `+N −M` with digits that roll as the counts grow during a turn.
private struct ChatLiveDiffCounts: View {
    @Environment(\.vesperTheme) private var theme
    let additions: Int
    let deletions: Int

    var body: some View {
        HStack(spacing: 6) {
            Text("+\(additions)")
                .foregroundStyle(theme.swiftUIColor("state-done", fallback: .green))
            Text("−\(deletions)")
                .foregroundStyle(theme.swiftUIColor("pill-blocked-fg", fallback: .red))
        }
        .font(.system(size: theme.pointSize(.micro), weight: .semibold, design: .monospaced))
        .monospacedDigit()
        .contentTransition(.numericText())
    }
}

/// Green/red split of a change's added and removed lines.
private struct ChatLiveDiffRatioBar: View {
    @Environment(\.vesperTheme) private var theme
    let addedFraction: Double
    var width: CGFloat = 56

    var body: some View {
        let addColor = theme.swiftUIColor("state-done", fallback: .green)
        let delColor = theme.swiftUIColor("pill-blocked-fg", fallback: .red)
        ZStack(alignment: .leading) {
            Capsule().fill(delColor.opacity(0.85))
            Capsule().fill(addColor).frame(width: width * addedFraction)
        }
        .frame(width: width, height: 5)
        .clipShape(Capsule())
    }
}

private struct ChatLiveDiffFileRow: View {
    @Environment(\.vesperTheme) private var theme
    let file: ChatLiveDiffSummary.File

    var body: some View {
        let p = theme.palette
        HStack(spacing: 8) {
            Image(systemName: "doc.text")
                .font(.system(size: 10))
                .foregroundStyle(p.tertiaryText)
            Text(file.fileName)
                .font(.system(size: theme.pointSize(.small), weight: .medium))
                .foregroundStyle(p.text)
                .lineLimit(1)
                .truncationMode(.middle)
            if !file.directory.isEmpty {
                Text(file.directory)
                    .font(.system(size: theme.pointSize(.micro), design: .monospaced))
                    .foregroundStyle(p.tertiaryText)
                    .lineLimit(1)
                    .truncationMode(.head)
            }
            Spacer(minLength: 6)
            ChatLiveDiffRatioBar(addedFraction: file.addedFraction, width: 40)
            ChatLiveDiffCounts(additions: file.additions, deletions: file.deletions)
                .frame(minWidth: 64, alignment: .trailing)
        }
        .frame(minHeight: 22)
        .transition(.opacity.combined(with: .move(edge: .leading)))
    }
}

// MARK: - A: inline ticker chip

/// Collapsed: one line (`Editing node_lease.rs  +42 −7`) in the live card. Expanded: a row per file.
struct ChatLiveDiffChipView: View {
    @Environment(\.vesperTheme) private var theme
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    let summary: ChatLiveDiffSummary
    let live: Bool

    @State private var expanded = false

    var body: some View {
        let p = theme.palette
        let count = summary.files.count
        VStack(alignment: .leading, spacing: 0) {
            Button {
                withAnimation(reduceMotion ? nil : .spring(response: 0.28, dampingFraction: 0.9)) { expanded.toggle() }
            } label: {
                HStack(spacing: 8) {
                    if live {
                        ChatPulsingStatusDot(color: theme.swiftUIColor("state-done", fallback: .green), size: 6, active: true)
                    } else {
                        Image(systemName: "pencil.line")
                            .font(.system(size: 10, weight: .semibold))
                            .foregroundStyle(p.secondaryText)
                    }
                    Text(headline(count: count))
                        .font(.system(size: theme.pointSize(.small), weight: .medium))
                        .foregroundStyle(p.text)
                        .lineLimit(1)
                        .truncationMode(.middle)
                    Spacer(minLength: 8)
                    ChatLiveDiffCounts(additions: summary.additions, deletions: summary.deletions)
                    Image(systemName: "chevron.right")
                        .font(.system(size: 9, weight: .semibold))
                        .foregroundStyle(p.tertiaryText)
                        .rotationEffect(.degrees(expanded ? 90 : 0))
                }
                .padding(.horizontal, 12)
                .padding(.vertical, 7)
                .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .help(expanded ? "Hide changed files" : "Show changed files")

            if expanded {
                Divider()
                VStack(alignment: .leading, spacing: 2) {
                    ForEach(summary.files) { ChatLiveDiffFileRow(file: $0) }
                }
                .padding(.horizontal, 12)
                .padding(.vertical, 6)
            }
        }
        .background(theme.swiftUIColor("surface-raised", fallback: p.surface), in: RoundedRectangle(cornerRadius: 10))
        .overlay(RoundedRectangle(cornerRadius: 10).stroke(p.border))
        .frame(maxWidth: 560, alignment: .leading)
        .animation(reduceMotion ? nil : .easeOut(duration: 0.2), value: summary)
    }

    private func headline(count: Int) -> String {
        if live, let latest = summary.latestFile { return "Editing \(latest.fileName)" }
        return "Edited \(count) \(count == 1 ? "file" : "files")"
    }
}

// MARK: - C: composer dock

/// Pinned above the composer while a turn runs: a stacked add/delete bar for the whole turn,
/// expanding upward into a per-file drawer.
struct ChatLiveDiffDock: View {
    @Environment(\.vesperTheme) private var theme
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    let summary: ChatLiveDiffSummary
    let turnKey: String

    @State private var expanded = false

    var body: some View {
        let p = theme.palette
        let count = summary.files.count
        VStack(alignment: .leading, spacing: 0) {
            Button {
                withAnimation(reduceMotion ? nil : .easeInOut(duration: 0.18)) { expanded.toggle() }
            } label: {
                HStack(spacing: 8) {
                    Image(systemName: "plusminus")
                        .font(.system(size: 10, weight: .semibold))
                        .foregroundStyle(p.secondaryText)
                    Text("\(count) \(count == 1 ? "file" : "files") changed")
                        .font(.system(size: theme.pointSize(.micro), weight: .semibold, design: .monospaced))
                        .foregroundStyle(p.text)
                    ChatLiveDiffRatioBar(addedFraction: summary.addedFraction, width: 72)
                    Spacer(minLength: 8)
                    ChatLiveDiffCounts(additions: summary.additions, deletions: summary.deletions)
                    Image(systemName: expanded ? "chevron.down" : "chevron.up")
                        .font(.system(size: 9, weight: .semibold))
                        .foregroundStyle(p.tertiaryText)
                }
                .padding(.horizontal, 12)
                .padding(.vertical, 7)
                .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .help(expanded ? "Collapse changed files" : "Expand changed files")

            if expanded {
                Divider()
                ScrollView {
                    VStack(alignment: .leading, spacing: 2) {
                        ForEach(summary.files) { ChatLiveDiffFileRow(file: $0) }
                    }
                    .padding(.horizontal, 12)
                    .padding(.vertical, 6)
                }
                .frame(height: min(CGFloat(count) * 24 + 12, 7 * 24 + 12))
            }
        }
        .background(theme.swiftUIColor("surface-raised", fallback: p.surface), in: RoundedRectangle(cornerRadius: 10))
        .overlay(RoundedRectangle(cornerRadius: 10).stroke(p.border))
        .animation(reduceMotion ? nil : .easeOut(duration: 0.2), value: summary)
        .onChange(of: turnKey) { _, _ in expanded = false }
    }
}

/// The composer's diff dock, reading live events itself so each event flush re-evaluates only
/// this view (like `ChatLivePlanBar`).
struct ChatLiveDiffDockHost: View {
    @Environment(NativeScreenContext.self) private var context

    let source: ChatLivePlanSource

    var body: some View {
        let summary = ChatLiveTurn.diffSummary(store: context.store, runId: source.runId, since: source.since)
        if let summary, !summary.isEmpty {
            ChatLiveDiffDock(summary: summary, turnKey: source.turnKey)
        }
    }
}
