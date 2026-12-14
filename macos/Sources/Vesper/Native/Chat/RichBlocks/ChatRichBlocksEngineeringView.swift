import SwiftUI
import VesperCore

// MARK: - Engineering rich block cards
//
// run, stacktrace and changeset here; flame, logs, cron and code-tour in
// `ChatRichBlocksEngineeringView+Profiles.swift`. The specs work everything out; these views draw.

// MARK: - Shared pieces

/// A `path:line` chip that copies itself, with a toast to say so.
struct EngLocationChip: View {
    @Environment(NativeScreenContext.self) private var context
    @Environment(\.vesperTheme) private var theme

    let location: String

    var body: some View {
        let p = theme.palette
        Button {
            context.copyToClipboard(location)
            context.showToast(ToastItemModel(id: "richblock.location", title: "Copied \(location)", tone: .success))
        } label: {
            Text(location)
                .font(.system(size: theme.pointSize(.micro) + 1, design: .monospaced))
                .foregroundStyle(p.secondaryText)
                .lineLimit(1)
                .truncationMode(.head)
                .padding(.horizontal, 6)
                .padding(.vertical, 2)
                .background(p.surface, in: RoundedRectangle(cornerRadius: 4))
                .overlay(RoundedRectangle(cornerRadius: 4).stroke(p.rowBorder))
        }
        .buttonStyle(.plain)
        .help("Copy \(location)")
        .accessibilityLabel("Copy location \(location)")
    }
}

/// A small tinted capsule with its meaning in words, so color is never the only signal.
struct EngTagPill: View {
    @Environment(\.vesperTheme) private var theme

    let text: String
    let color: Color
    var monospaced = false

    var body: some View {
        Text(text)
            .font(.system(size: theme.pointSize(.micro), weight: .semibold, design: monospaced ? .monospaced : .default))
            .foregroundStyle(color)
            .padding(.horizontal, 6)
            .padding(.vertical, 2)
            .background(color.opacity(theme.mode == .dark ? 0.2 : 0.12), in: Capsule())
    }
}

/// An icon button for a card header.
struct EngHeaderIconButton: View {
    @Environment(\.vesperTheme) private var theme

    let symbol: String
    let help: String
    let action: () -> Void

    var body: some View {
        Button(action: action) {
            Image(systemName: symbol)
                .imageScale(.small)
                .foregroundStyle(theme.palette.tertiaryText)
        }
        .buttonStyle(.plain)
        .help(help)
        .accessibilityLabel(help)
    }
}

/// Theme colors the engineering cards share: `pass`, `fail` and `warn` for text and the tinted
/// chips behind it, the `…Fill` ones for bars.
@MainActor
enum EngColors {
    static func pass(_ theme: ThemeTokens) -> Color { ChatVizPalette.toneTextColor("success", theme: theme) }
    static func fail(_ theme: ThemeTokens) -> Color { ChatVizPalette.toneTextColor("error", theme: theme) }
    static func warn(_ theme: ThemeTokens) -> Color { ChatVizPalette.toneTextColor("warning", theme: theme) }
    static func passFill(_ theme: ThemeTokens) -> Color { ChatVizPalette.toneColor("success", theme: theme) }
    static func failFill(_ theme: ThemeTokens) -> Color { ChatVizPalette.toneColor("error", theme: theme) }
}

// MARK: - run

struct ChatRunCardView: View {
    @Environment(\.vesperTheme) private var theme

    let spec: ChatRunSpec
    let env: ChatRichBlockEnv

    var body: some View {
        let p = theme.palette
        ChatVizCard(
            icon: ChatRichBlockKind.run.symbol,
            title: spec.title ?? ChatRichBlockKind.run.displayName,
            subtitle: spec.runs.count > 1 ? "\(spec.runs.count) runs" : nil
        ) {
            VStack(alignment: .leading, spacing: 0) {
                ForEach(Array(spec.runs.enumerated()), id: \.offset) { index, run in
                    if index > 0 { Rectangle().fill(p.rowBorder).frame(height: 1) }
                    EngRunSection(run: run, index: index, env: env)
                }
            }
        }
    }
}

private struct EngRunSection: View {
    @Environment(NativeScreenContext.self) private var context
    @Environment(\.vesperTheme) private var theme

    let run: ChatRunSpec.Run
    let index: Int
    let env: ChatRichBlockEnv

    /// Output taller than this many lines scrolls at a fixed height.
    private static let scrollingLineCount = 16

    var body: some View {
        let p = theme.palette
        VStack(alignment: .leading, spacing: 8) {
            if let label = run.label {
                Text(label.uppercased())
                    .font(.system(size: theme.pointSize(.micro), weight: .semibold))
                    .foregroundStyle(p.tertiaryText)
            }
            commandRow
            if let summary = run.summary, summary.total > 0 {
                EngRunSummaryBar(summary: summary)
            }
            if !run.failures.isEmpty {
                VStack(alignment: .leading, spacing: 6) {
                    ForEach(Array(run.failures.enumerated()), id: \.offset) { _, failure in
                        failureRow(failure)
                    }
                }
            }
            if let output = run.output {
                outputSection(output)
            }
        }
        .padding(12)
        .frame(maxWidth: .infinity, alignment: .leading)
    }

    private var commandRow: some View {
        let p = theme.palette
        return HStack(alignment: .firstTextBaseline, spacing: 8) {
            Text(commandText)
                .fixedSize(horizontal: false, vertical: true)
            Spacer(minLength: 8)
            Button {
                context.copyToClipboard(run.command)
                context.showToast(ToastItemModel(id: "run.command", title: "Copied command", tone: .success))
            } label: {
                Image(systemName: "doc.on.doc")
                    .imageScale(.small)
                    .foregroundStyle(p.tertiaryText)
            }
            .buttonStyle(.plain)
            .help("Copy command")
            .accessibilityLabel("Copy command")
            if let label = run.outcomeLabel {
                EngTagPill(text: label, color: run.outcome == .passed ? EngColors.pass(theme) : EngColors.fail(theme), monospaced: true)
            }
            if let duration = run.durationText {
                Text(duration)
                    .font(.system(size: theme.pointSize(.small), design: .monospaced))
                    .foregroundStyle(p.secondaryText)
            }
        }
        .textSelection(.enabled)
    }

    /// `$ ` muted, then the command.
    private var commandText: AttributedString {
        var prompt = AttributedString("$ ")
        prompt.foregroundColor = theme.palette.tertiaryText
        prompt.font = .system(size: theme.pointSize(.mono), design: .monospaced)
        var command = AttributedString(run.command)
        command.foregroundColor = theme.palette.text
        command.font = .system(size: theme.pointSize(.mono), weight: .medium, design: .monospaced)
        return prompt + command
    }

    private func failureRow(_ failure: ChatRunSpec.Failure) -> some View {
        let p = theme.palette
        return VStack(alignment: .leading, spacing: 3) {
            HStack(alignment: .firstTextBaseline, spacing: 6) {
                Image(systemName: "xmark.circle.fill")
                    .imageScale(.small)
                    .foregroundStyle(EngColors.fail(theme))
                    .accessibilityHidden(true)
                Text(failure.name)
                    .font(.system(size: theme.pointSize(.mono), weight: .bold, design: .monospaced))
                    .foregroundStyle(p.text)
                    .textSelection(.enabled)
                Spacer(minLength: 6)
                if let location = failure.location { EngLocationChip(location: location) }
            }
            if let message = failure.message {
                Text(message)
                    .font(.system(size: theme.pointSize(.mono), design: .monospaced))
                    .foregroundStyle(EngColors.fail(theme))
                    .textSelection(.enabled)
                    .fixedSize(horizontal: false, vertical: true)
                    .padding(.leading, 20)
            }
        }
        .accessibilityElement(children: .contain)
        .accessibilityLabel("Failed: \(failure.name)")
    }

    private func outputSection(_ output: String) -> some View {
        let p = theme.palette
        let expanded = ChatRichBlockStateStore.shared.bool(env, "run.\(index).output")
        let lineCount = run.outputLineCount
        return VStack(alignment: .leading, spacing: 6) {
            Button {
                withAnimation(.easeOut(duration: 0.15)) { expanded.wrappedValue.toggle() }
            } label: {
                HStack(spacing: 4) {
                    Image(systemName: expanded.wrappedValue ? "chevron.down" : "chevron.right")
                        .font(.system(size: 9, weight: .semibold))
                    Text(expanded.wrappedValue ? "Hide output" : "Show output")
                        .font(.system(size: theme.pointSize(.small), weight: .medium))
                    Text("\(lineCount) \(lineCount == 1 ? "line" : "lines")")
                        .font(.system(size: theme.pointSize(.small)))
                        .foregroundStyle(p.tertiaryText)
                }
                .foregroundStyle(p.secondaryText)
                .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .accessibilityLabel(expanded.wrappedValue ? "Hide output" : "Show output, \(lineCount) lines")
            if expanded.wrappedValue {
                let text = Text(output)
                    .font(.system(size: theme.pointSize(.mono) - 1, design: .monospaced))
                    .foregroundStyle(p.text)
                    .textSelection(.enabled)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .padding(10)
                Group {
                    if lineCount > Self.scrollingLineCount {
                        ScrollView(.vertical) { text }.frame(height: 260)
                    } else {
                        text
                    }
                }
                .background(p.surface.opacity(0.6), in: RoundedRectangle(cornerRadius: 6))
                .overlay(RoundedRectangle(cornerRadius: 6).stroke(p.rowBorder))
            }
        }
    }
}

/// A proportional passed / failed / skipped bar with its counts in words.
private struct EngRunSummaryBar: View {
    @Environment(\.vesperTheme) private var theme

    let summary: ChatRunSpec.Summary

    var body: some View {
        let p = theme.palette
        let parts: [(Int, Color)] = [
            (Int(summary.passed), EngColors.passFill(theme)),
            (Int(summary.failed), EngColors.failFill(theme)),
            (Int(summary.skipped), p.tertiaryText.opacity(0.6)),
        ].filter { $0.0 > 0 }
        VStack(alignment: .leading, spacing: 4) {
            GeometryReader { geo in
                let gaps = CGFloat(max(0, parts.count - 1)) * 2
                HStack(spacing: 2) {
                    ForEach(Array(parts.enumerated()), id: \.offset) { _, part in
                        RoundedRectangle(cornerRadius: 2)
                            .fill(part.1)
                            .frame(width: max(2, (geo.size.width - gaps) * CGFloat(part.0) / CGFloat(max(1, Int(summary.total)))))
                    }
                }
            }
            .frame(height: 6)
            .accessibilityHidden(true)
            HStack(spacing: 10) {
                if summary.passed > 0 { count(Int(summary.passed), "passed", EngColors.pass(theme)) }
                if summary.failed > 0 { count(Int(summary.failed), "failed", EngColors.fail(theme)) }
                if summary.skipped > 0 { count(Int(summary.skipped), "skipped", p.secondaryText) }
            }
        }
        .accessibilityElement(children: .combine)
    }

    private func count(_ n: Int, _ word: String, _ color: Color) -> some View {
        HStack(spacing: 3) {
            Text("\(n)")
                .font(.system(size: theme.pointSize(.small), weight: .semibold, design: .monospaced))
                .foregroundStyle(color)
            Text(word)
                .font(.system(size: theme.pointSize(.small)))
                .foregroundStyle(theme.palette.secondaryText)
        }
    }
}

// MARK: - stacktrace

struct ChatStacktraceCardView: View {
    @Environment(NativeScreenContext.self) private var context
    @Environment(\.vesperTheme) private var theme

    let spec: ChatStacktraceSpec
    let env: ChatRichBlockEnv

    private var store: ChatRichBlockStateStore { .shared }

    /// The folded runs the person opened, keyed by their first frame.
    private var expandedRuns: Set<Int> {
        guard case .array(let items)? = store.value(env, "expanded") else { return [] }
        return Set(items.compactMap { if case .int(let n) = $0 { n } else { nil } })
    }

    var body: some View {
        let p = theme.palette
        let showAll = store.bool(env, "showAll")
        let hasLibraryFrames = spec.frames.contains { !$0.inApp } && spec.frames.contains(where: \.inApp)
        ChatVizCard(
            icon: ChatRichBlockKind.stacktrace.symbol,
            title: spec.title ?? ChatRichBlockKind.stacktrace.displayName,
            subtitle: subtitle
        ) {
            HStack(spacing: 10) {
                if hasLibraryFrames {
                    Button {
                        showAll.wrappedValue.toggle()
                    } label: {
                        Text(showAll.wrappedValue ? "Fold library frames" : "Show all frames")
                            .font(.system(size: theme.pointSize(.small)))
                            .foregroundStyle(p.secondaryText)
                    }
                    .buttonStyle(.plain)
                    .help(showAll.wrappedValue ? "Fold library frames" : "Show every frame")
                }
                EngHeaderIconButton(symbol: "doc.on.doc", help: "Copy trace") {
                    context.copyToClipboard(env.source.isEmpty ? spec.plainText : env.source)
                    context.showToast(ToastItemModel(id: "stacktrace.copy", title: "Copied stack trace", tone: .success))
                }
            }
        } content: {
            VStack(alignment: .leading, spacing: 0) {
                if let error = spec.error {
                    Text(error)
                        .font(.system(size: theme.pointSize(.mono) + 1, weight: .semibold, design: .monospaced))
                        .foregroundStyle(EngColors.fail(theme))
                        .textSelection(.enabled)
                        .fixedSize(horizontal: false, vertical: true)
                        .frame(maxWidth: .infinity, alignment: .leading)
                        .padding(12)
                        .background(EngColors.fail(theme).opacity(0.07))
                    Rectangle().fill(p.rowBorder).frame(height: 1)
                }
                let highlighted = spec.highlightedFrameIndex
                VStack(alignment: .leading, spacing: 0) {
                    ForEach(spec.rows(showAll: showAll.wrappedValue, expanded: expandedRuns), id: \.self) { row in
                        switch row {
                        case .frame(let index):
                            let i = Int(index)
                            if let cause = spec.frames[i].cause { causeRow(cause) }
                            frameRow(spec.frames[i], index: i, highlighted: i == highlighted)
                        case .folded(let start, let count):
                            if let cause = spec.frames[Int(start)].cause { causeRow(cause) }
                            foldedRow(start: Int(start), count: Int(count))
                        }
                    }
                }
                .padding(.vertical, 4)
            }
        }
    }

    private var subtitle: String {
        let library = spec.frames.filter { !$0.inApp }.count
        var parts = ["\(spec.frames.count) \(spec.frames.count == 1 ? "frame" : "frames")"]
        if library > 0 { parts.append("\(library) library") }
        if let language = spec.language { parts.insert(language, at: 0) }
        return parts.joined(separator: " · ")
    }

    private func causeRow(_ cause: String) -> some View {
        Text(cause)
            .font(.system(size: theme.pointSize(.small), weight: .semibold, design: .monospaced))
            .foregroundStyle(theme.palette.secondaryText)
            .textSelection(.enabled)
            .fixedSize(horizontal: false, vertical: true)
            .padding(.horizontal, 12)
            .padding(.top, 10)
            .padding(.bottom, 4)
    }

    private func frameRow(_ frame: ChatStacktraceSpec.Frame, index: Int, highlighted: Bool) -> some View {
        let p = theme.palette
        return HStack(alignment: .firstTextBaseline, spacing: 8) {
            Text("\(index + 1)")
                .font(.system(size: theme.pointSize(.micro), design: .monospaced))
                .foregroundStyle(p.tertiaryText)
                .frame(width: 22, alignment: .trailing)
            VStack(alignment: .leading, spacing: 3) {
                Text(frame.displayName)
                    .font(.system(size: theme.pointSize(.mono), weight: highlighted ? .semibold : .regular, design: .monospaced))
                    .foregroundStyle(frame.inApp ? p.text : p.secondaryText)
                    .textSelection(.enabled)
                    .fixedSize(horizontal: false, vertical: true)
                if let code = frame.code {
                    Text(code)
                        .font(.system(size: theme.pointSize(.micro) + 1, design: .monospaced))
                        .foregroundStyle(p.tertiaryText)
                        .textSelection(.enabled)
                }
                if highlighted {
                    EngTagPill(text: "first frame in your code", color: p.accent)
                }
            }
            Spacer(minLength: 8)
            if let location = frame.location { EngLocationChip(location: location) }
        }
        .padding(.horizontal, 12)
        .padding(.vertical, 5)
        .background(highlighted ? p.accent.opacity(theme.mode == .dark ? 0.12 : 0.07) : .clear)
        .overlay(alignment: .leading) {
            if highlighted { Rectangle().fill(p.accent).frame(width: 3) }
        }
        .accessibilityElement(children: .combine)
    }

    private func foldedRow(start: Int, count: Int) -> some View {
        let p = theme.palette
        return Button {
            var runs = expandedRuns
            runs.insert(start)
            store.set(env, "expanded", .array(runs.sorted().map { .int($0) }))
        } label: {
            HStack(spacing: 6) {
                Image(systemName: "chevron.right")
                    .font(.system(size: 9, weight: .semibold))
                Text("\(count) library frames")
                    .font(.system(size: theme.pointSize(.small)))
            }
            .foregroundStyle(p.tertiaryText)
            .padding(.leading, 42)
            .padding(.vertical, 5)
            .frame(maxWidth: .infinity, alignment: .leading)
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .help("Show these \(count) library frames")
    }
}

// MARK: - changeset

struct ChatChangesetCardView: View {
    @Environment(NativeScreenContext.self) private var context
    @Environment(\.vesperTheme) private var theme

    let spec: ChatChangesetSpec
    let env: ChatRichBlockEnv

    var body: some View {
        let p = theme.palette
        ChatVizCard(
            icon: ChatRichBlockKind.changeset.symbol,
            title: spec.title ?? ChatRichBlockKind.changeset.displayName,
            subtitle: spec.summaryText
        ) {
            EngHeaderIconButton(symbol: "doc.on.doc", help: "Copy paths") {
                context.copyToClipboard(spec.files.map(\.path).joined(separator: "\n"))
                context.showToast(ToastItemModel(id: "changeset.paths", title: "Copied \(spec.files.count) \(spec.files.count == 1 ? "path" : "paths")", tone: .success))
            }
        } content: {
            VStack(alignment: .leading, spacing: 0) {
                ForEach(Array(spec.files.enumerated()), id: \.offset) { index, file in
                    if index > 0 { Rectangle().fill(p.rowBorder).frame(height: 1) }
                    fileRow(file)
                }
            }
        }
    }

    private func statusColor(_ status: ChatChangesetSpec.Status) -> Color {
        switch status {
        case .added: EngColors.pass(theme)
        case .modified: EngColors.warn(theme)
        case .deleted: EngColors.fail(theme)
        case .renamed: theme.palette.accent
        }
    }

    private func fileRow(_ file: ChatChangesetSpec.File) -> some View {
        let p = theme.palette
        let color = statusColor(file.status)
        return HStack(alignment: .top, spacing: 10) {
            Text(file.status.letter)
                .font(.system(size: theme.pointSize(.micro), weight: .bold, design: .monospaced))
                .foregroundStyle(color)
                .frame(width: 18, height: 18)
                .background(color.opacity(theme.mode == .dark ? 0.2 : 0.13), in: RoundedRectangle(cornerRadius: 4))
                .help(file.status.rawValue.capitalized)
                .accessibilityLabel(file.status.rawValue)
            VStack(alignment: .leading, spacing: 2) {
                Text(pathText(file))
                    .font(.system(size: theme.pointSize(.mono), design: .monospaced))
                    .textSelection(.enabled)
                    .fixedSize(horizontal: false, vertical: true)
                if let note = file.note {
                    Text(note)
                        .font(.system(size: theme.pointSize(.small)))
                        .foregroundStyle(p.secondaryText)
                        .fixedSize(horizontal: false, vertical: true)
                }
            }
            Spacer(minLength: 8)
            counts(file)
        }
        .padding(.horizontal, 12)
        .padding(.vertical, 7)
    }

    /// The directory dimmed and the file name emphasized; a rename leads with its old path.
    private func pathText(_ file: ChatChangesetSpec.File) -> AttributedString {
        let p = theme.palette
        var out = AttributedString()
        if let from = file.from {
            var old = AttributedString(from)
            old.foregroundColor = p.tertiaryText
            out += old
            var arrow = AttributedString(" → ")
            arrow.foregroundColor = p.tertiaryText
            out += arrow
        }
        var dir = AttributedString(file.directory)
        dir.foregroundColor = p.secondaryText
        var name = AttributedString(file.fileName)
        name.foregroundColor = p.text
        name.font = .system(size: theme.pointSize(.mono), weight: .semibold, design: .monospaced)
        out += dir
        out += name
        return out
    }

    @ViewBuilder
    private func counts(_ file: ChatChangesetSpec.File) -> some View {
        let p = theme.palette
        if file.binary {
            Text("binary")
                .font(.system(size: theme.pointSize(.small)))
                .foregroundStyle(p.tertiaryText)
        } else if file.additions != nil || file.deletions != nil {
            let adds = Int(file.additions ?? 0)
            let dels = Int(file.deletions ?? 0)
            HStack(spacing: 6) {
                Text("+\(adds)")
                    .foregroundStyle(adds > 0 ? EngColors.pass(theme) : p.tertiaryText)
                Text("−\(dels)")
                    .foregroundStyle(dels > 0 ? EngColors.fail(theme) : p.tertiaryText)
                changeBar(adds: adds, dels: dels)
            }
            .font(.system(size: theme.pointSize(.small), design: .monospaced))
            .accessibilityElement(children: .ignore)
            .accessibilityLabel("\(adds) added, \(dels) deleted")
        }
    }

    /// A bar scaled to the file that changed most, split additions / deletions.
    private func changeBar(adds: Int, dels: Int) -> some View {
        let width: CGFloat = 44
        let scale = CGFloat(max(1, spec.maxChangedLines))
        let addWidth = width * CGFloat(adds) / scale
        let delWidth = width * CGFloat(dels) / scale
        return HStack(spacing: 0) {
            Rectangle().fill(EngColors.passFill(theme)).frame(width: addWidth)
            Rectangle().fill(EngColors.failFill(theme)).frame(width: delWidth)
            Spacer(minLength: 0)
        }
        .frame(width: width, height: 5)
        .background(theme.palette.rowBorder)
        .clipShape(RoundedRectangle(cornerRadius: 2))
        .accessibilityHidden(true)
    }
}
