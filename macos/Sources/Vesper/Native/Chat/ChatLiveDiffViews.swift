import SwiftUI
import VesperCore

// MARK: - Shared pieces

/// Cheap animation key so SwiftUI doesn't deep-compare every hunk/line/segment on each redraw.
private struct ChatLiveDiffAnimationKey: Equatable {
    let fileCount: Int
    let additions: Int
    let deletions: Int
    let latestPath: String?

    init(_ summary: ChatLiveDiffSummary) {
        self.fileCount = summary.files.count
        self.additions = summary.additions
        self.deletions = summary.deletions
        self.latestPath = summary.latestFile?.path
    }
}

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
    /// Whether the file's hunks are showing, or nil for a row that doesn't open (the dock).
    var isOpen: Bool? = nil

    var body: some View {
        let p = theme.palette
        HStack(spacing: 8) {
            if let isOpen {
                Image(systemName: "chevron.right")
                    .font(.system(size: 8, weight: .semibold))
                    .foregroundStyle(p.tertiaryText)
                    .rotationEffect(.degrees(isOpen ? 90 : 0))
                    .frame(width: 10)
            } else {
                Image(systemName: "doc.text")
                    .font(.system(size: 10))
                    .foregroundStyle(p.tertiaryText)
            }
            Text(file.fileName)
                .font(.system(size: theme.pointSize(.small), weight: .medium))
                .foregroundStyle(p.text)
                .lineLimit(1)
                .truncationMode(.middle)
            if file.isNewFile {
                Text("NEW")
                    .font(.system(size: 9, weight: .semibold))
                    .tracking(0.4)
                    .foregroundStyle(theme.swiftUIColor("state-done", fallback: .green))
                    .padding(.horizontal, 5)
                    .padding(.vertical, 1)
                    .background(
                        theme.swiftUIColor("state-done", fallback: .green).opacity(0.14),
                        in: RoundedRectangle(cornerRadius: 4)
                    )
                    .help("Created in this turn")
            }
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
        .contentShape(Rectangle())
        .transition(.opacity.combined(with: .move(edge: .leading)))
    }
}

/// A file's changed lines, terminal style: line numbers, `+`/`−` gutter, tinted rows and the
/// changed words marked. Shows the first few lines with a control for the rest; long lines are
/// cut at the card's edge (the Code Inspector has the full diff).
private struct ChatLiveDiffHunksView: View {
    @Environment(\.vesperTheme) private var theme
    let file: ChatLiveDiffSummary.File

    @State private var showAll = false

    static let previewLines = 6

    private enum Item: Identifiable {
        case line(id: String, ChatLiveDiffSummary.Line)
        case gap(id: String)

        var id: String {
            switch self {
            case .line(let id, _), .gap(let id): id
            }
        }
    }

    var body: some View {
        let p = theme.palette
        let items = flatItems
        let lineCount = items.reduce(0) { n, item in if case .line = item { return n + 1 }; return n }
        let omitted = file.hunks.reduce(0) { $0 + Int($1.omittedLines) }
        let shown = showAll ? items : previewItems(items)
        let hidden = showAll ? 0 : lineCount - shown.reduce(0) { n, item in if case .line = item { return n + 1 }; return n }
        let digits = String(file.hunks.flatMap(\.lines).compactMap(\.lineNumber).max() ?? 0).count
        let hasNumbers = file.hunks.contains { $0.lines.contains { $0.lineNumber != nil } }
        let numberWidth: CGFloat? = hasNumbers ? CGFloat(max(digits, 2)) * monoCharWidth + 4 : nil
        VStack(alignment: .leading, spacing: 0) {
            if showAll && lineCount > 24 {
                ScrollView(.vertical, showsIndicators: true) {
                    LazyVStack(alignment: .leading, spacing: 0) {
                        hunkRows(shown, numberWidth: numberWidth)
                    }
                }
                .frame(maxHeight: 360)
            } else {
                hunkRows(shown, numberWidth: numberWidth)
            }
            if hidden > 0 {
                footer {
                    Button("Show \(hidden + omitted) more \(hidden + omitted == 1 ? "line" : "lines")") { showAll = true }
                        .buttonStyle(.plain)
                        .foregroundStyle(p.accent)
                }
            } else if omitted > 0 {
                footer {
                    Text("\(omitted) more \(omitted == 1 ? "line" : "lines") not shown")
                        .foregroundStyle(p.tertiaryText)
                }
            }
        }
        .textSelection(.enabled)
        .background(p.background, in: RoundedRectangle(cornerRadius: 7))
        .clipShape(RoundedRectangle(cornerRadius: 7))
        .overlay(RoundedRectangle(cornerRadius: 7).stroke(p.border))
        .padding(.leading, 18)
        .padding(.top, 2)
        .padding(.bottom, 6)
    }

    private var monoCharWidth: CGFloat { theme.pointSize(.mono) * 0.62 }

    @ViewBuilder
    private func hunkRows(_ items: [Item], numberWidth: CGFloat?) -> some View {
        let p = theme.palette
        ForEach(items) { item in
            switch item {
            case .line(_, let line):
                row(line, numberWidth: numberWidth)
            case .gap:
                Text("⋯")
                    .font(.system(size: theme.pointSize(.micro), design: .monospaced))
                    .foregroundStyle(p.tertiaryText)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .padding(.horizontal, 8)
                    .padding(.vertical, 1)
                    .background(p.accent.opacity(0.06))
            }
        }
    }

    /// Every hunk's lines in order, with a gap marker between hunks.
    private var flatItems: [Item] {
        var out: [Item] = []
        for (h, hunk) in file.hunks.enumerated() {
            if h > 0 { out.append(.gap(id: "g\(h)")) }
            for (i, line) in hunk.lines.enumerated() { out.append(.line(id: "\(h).\(i)", line)) }
        }
        return out
    }

    private func previewItems(_ items: [Item]) -> [Item] {
        var out: [Item] = []
        var lines = 0
        for item in items {
            if case .line = item {
                guard lines < Self.previewLines else { break }
                lines += 1
            }
            out.append(item)
        }
        if case .gap? = out.last { out.removeLast() }
        return out
    }

    private func footer(@ViewBuilder _ content: () -> some View) -> some View {
        content()
            .font(.system(size: theme.pointSize(.micro), weight: .medium))
            .frame(maxWidth: .infinity, alignment: .leading)
            .padding(.horizontal, 8)
            .padding(.vertical, 3)
            .overlay(alignment: .top) { Rectangle().fill(theme.palette.rowBorder).frame(height: 1) }
    }

    private func row(_ line: ChatLiveDiffSummary.Line, numberWidth: CGFloat?) -> some View {
        let p = theme.palette
        return HStack(alignment: .firstTextBaseline, spacing: 0) {
            if let numberWidth {
                Text(line.lineNumber.map(String.init) ?? "")
                    .foregroundStyle(p.tertiaryText)
                    .frame(width: numberWidth, alignment: .trailing)
                    .padding(.trailing, 6)
                    .accessibilityHidden(true)
            }
            Text(sign(line.kind))
                .foregroundStyle(signColor(line.kind))
                .frame(width: 12, alignment: .center)
                .accessibilityHidden(true)
            Text(attributed(line))
                .lineLimit(1)
                .truncationMode(.tail)
                .frame(maxWidth: .infinity, alignment: .leading)
        }
        .font(.system(size: theme.pointSize(.mono), design: .monospaced))
        .padding(.leading, numberWidth == nil ? 4 : 2)
        .padding(.trailing, 8)
        .padding(.vertical, 1)
        .background(rowBackground(line.kind))
    }

    private func attributed(_ line: ChatLiveDiffSummary.Line) -> AttributedString {
        var out = AttributedString()
        let mark = line.kind == .added
            ? theme.swiftUIColor("state-done", fallback: .green).opacity(theme.mode == .dark ? 0.38 : 0.28)
            : theme.swiftUIColor("pill-blocked-fg", fallback: .red).opacity(theme.mode == .dark ? 0.38 : 0.25)
        for segment in line.segments {
            var part = AttributedString(segment.text.replacingOccurrences(of: "\t", with: "    "))
            part.foregroundColor = line.kind == .context ? theme.palette.secondaryText : theme.palette.text
            if segment.changed { part.backgroundColor = mark }
            out.append(part)
        }
        return out.characters.isEmpty ? AttributedString(" ") : out
    }

    private func sign(_ kind: ChatLiveDiffSummary.LineKind) -> String {
        switch kind {
        case .added: "+"
        case .removed: "−"
        case .context: " "
        }
    }

    private func signColor(_ kind: ChatLiveDiffSummary.LineKind) -> Color {
        switch kind {
        case .added: theme.swiftUIColor("state-done", fallback: .green)
        case .removed: theme.swiftUIColor("pill-blocked-fg", fallback: .red)
        case .context: theme.palette.tertiaryText
        }
    }

    private func rowBackground(_ kind: ChatLiveDiffSummary.LineKind) -> Color {
        switch kind {
        case .added: theme.swiftUIColor("state-done", fallback: .green).opacity(theme.mode == .dark ? 0.16 : 0.12)
        case .removed: theme.swiftUIColor("pill-blocked-fg", fallback: .red).opacity(theme.mode == .dark ? 0.16 : 0.11)
        case .context: .clear
        }
    }
}

// MARK: - A: inline ticker chip

/// Collapsed by default: one line (`Editing node_lease.rs  +42 −7`) in the live card, deferring
/// hunk computation until expanded. Expanded: a row per file, each opening in place onto its
/// changed lines. The latest file opens by itself until the person toggles it.
struct ChatLiveDiffChipView: View {
    @Environment(\.vesperTheme) private var theme
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    let summary: ChatLiveDiffSummary
    let live: Bool
    private let expandedBinding: Binding<Bool>?

    @State private var localExpanded: Bool
    /// Files the person opened or closed; the rest follow `isOpen`'s default.
    @State private var fileToggles: [String: Bool] = [:]

    init(
        summary: ChatLiveDiffSummary,
        live: Bool,
        expanded: Binding<Bool>? = nil,
        initiallyExpanded: Bool = false
    ) {
        self.summary = summary
        self.live = live
        self.expandedBinding = expanded
        _localExpanded = State(initialValue: initiallyExpanded)
    }

    private var expanded: Bool {
        expandedBinding?.wrappedValue ?? localExpanded
    }

    private func toggleExpanded() {
        if let expandedBinding {
            expandedBinding.wrappedValue.toggle()
        } else {
            localExpanded.toggle()
        }
    }

    var body: some View {
        let p = theme.palette
        let count = summary.files.count
        VStack(alignment: .leading, spacing: 0) {
            Button {
                withAnimation(reduceMotion ? nil : .spring(response: 0.28, dampingFraction: 0.9)) { toggleExpanded() }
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
                    ForEach(summary.files) { file in
                        fileSection(file)
                    }
                }
                .padding(.horizontal, 12)
                .padding(.vertical, 6)
            }
        }
        .background(theme.swiftUIColor("surface-raised", fallback: p.surface), in: RoundedRectangle(cornerRadius: 10))
        .overlay(RoundedRectangle(cornerRadius: 10).stroke(p.border))
        .frame(maxWidth: 560, alignment: .leading)
        .animation(reduceMotion ? nil : .easeOut(duration: 0.2), value: ChatLiveDiffAnimationKey(summary))
    }

    @ViewBuilder
    private func fileSection(_ file: ChatLiveDiffSummary.File) -> some View {
        if file.hunks.isEmpty {
            ChatLiveDiffFileRow(file: file)
        } else {
            let open = isOpen(file)
            VStack(alignment: .leading, spacing: 0) {
                Button {
                    withAnimation(reduceMotion ? nil : .easeInOut(duration: 0.16)) { fileToggles[file.path] = !open }
                } label: {
                    ChatLiveDiffFileRow(file: file, isOpen: open)
                }
                .buttonStyle(.plain)
                .help(open ? "Hide changes in \(file.fileName)" : "Show changes in \(file.fileName)")
                if open {
                    ChatLiveDiffHunksView(file: file)
                        .transition(.opacity)
                }
            }
        }
    }

    private func isOpen(_ file: ChatLiveDiffSummary.File) -> Bool {
        fileToggles[file.path] ?? (file.path == summary.latestFile?.path)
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
        .animation(reduceMotion ? nil : .easeOut(duration: 0.2), value: ChatLiveDiffAnimationKey(summary))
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
