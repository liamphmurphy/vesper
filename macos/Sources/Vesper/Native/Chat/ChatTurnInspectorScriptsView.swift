import AppKit
import SwiftUI
import VesperCore

/// The Turn Inspector's "Scripts" section: every `run_script` call in the latest turn, with its
/// code, a timing chart of its tool calls, its logs and its result. A leaf view on purpose: it
/// reads the live-events query, which refetches on every runner flush (see `ChatLiveTurn`).
struct ChatTurnInspectorScriptsSection: View {
    @Environment(NativeScreenContext.self) private var context
    @Environment(\.vesperTheme) private var theme

    let session: API.ChatSession?
    let messages: [API.ChatMessage]
    /// The script "Open in Inspector" asked for, which may be from an earlier turn.
    let focusScriptId: String?

    /// Cards whose expansion the person flipped from the default.
    @State private var toggled: Set<String> = []

    static func anchorId(_ scriptId: String) -> String { "script:\(scriptId)" }

    private var source: ChatScriptInspectorLogic.TurnSource? {
        ChatScriptInspectorLogic.latestTurnSource(
            messages: messages,
            running: session?.state == .running,
            currentRunId: session?.currentRunId
        )
    }

    var body: some View {
        let source = self.source
        let scripts = latestScripts(source)
        let earlier = earlierFocusedScript(latest: scripts, source: source)
        let expandedByDefault = earlier?.id ?? ccChatScriptDefaultExpandedId(scriptIds: scripts.map(\.id), focusId: focusScriptId)
        let now = Date()

        // A stack rather than a Group, so the loading tasks below run before there is anything to show.
        VStack(alignment: .leading, spacing: 0) {
            if !scripts.isEmpty || earlier != nil {
                VStack(alignment: .leading, spacing: 8) {
                    header(scripts: scripts + (earlier.map { [$0] } ?? []), now: now)
                    if let earlier {
                        Text("From an earlier turn")
                            .font(.system(size: theme.pointSize(.micro), weight: .medium))
                            .foregroundStyle(theme.palette.tertiaryText)
                        card(earlier, title: "Script", defaultExpanded: expandedByDefault, live: false, now: now)
                        if !scripts.isEmpty {
                            Text("Latest turn")
                                .font(.system(size: theme.pointSize(.micro), weight: .medium))
                                .foregroundStyle(theme.palette.tertiaryText)
                                .padding(.top, 4)
                        }
                    }
                    ForEach(Array(scripts.enumerated()), id: \.element.id) { idx, script in
                        card(script, title: "Script \(idx + 1)", defaultExpanded: expandedByDefault, live: source?.live == true, now: now)
                    }
                }
            }
        }
        .task(id: source?.runId) {
            // The transcript loads finished runs' events; load them here too so the inspector
            // doesn't depend on which messages the transcript has scrolled into view.
            if let source, !source.live {
                context.store.load(API.listRunEvents(id: source.runId))
            }
        }
        .task(id: focusScriptId) {
            guard focusScriptId != nil else { return }
            for runId in candidateRunIds(source) {
                context.store.load(API.listRunEvents(id: runId))
            }
        }
        .onChange(of: focusScriptId) { _, _ in
            toggled = []
        }
    }

    // MARK: Data

    private func latestScripts(_ source: ChatScriptInspectorLogic.TurnSource?) -> [ChatScriptRun] {
        guard let source else { return [] }
        if source.live {
            return ChatLiveTurn.activity(store: context.store, runId: source.runId, since: source.since)?.scripts ?? []
        }
        let events = context.store.entry(API.listRunEvents(id: source.runId)).data?.events ?? []
        return ChatTurnActivity.finishedTurn(
            runId: source.runId,
            events: events,
            outcome: source.outcome,
            since: source.since,
            until: source.until,
            end: source.end
        ).scripts
    }

    /// A chat's run spans many turns, so a script that isn't in the latest one is found by folding
    /// each run's events whole, newest run first.
    private func earlierFocusedScript(
        latest: [ChatScriptRun], source: ChatScriptInspectorLogic.TurnSource?
    ) -> ChatScriptRun? {
        guard let focusScriptId, !latest.contains(where: { $0.id == focusScriptId }) else { return nil }
        for runId in candidateRunIds(source) {
            guard let events = context.store.entry(API.listRunEvents(id: runId)).data?.events else { continue }
            let run = ChatTurnActivity.finishedTurn(runId: runId, events: events, outcome: .done)
            if let script = run.scripts.first(where: { $0.id == focusScriptId }) { return script }
        }
        return nil
    }

    private func candidateRunIds(_ source: ChatScriptInspectorLogic.TurnSource?) -> [String] {
        var seen: Set<String> = []
        let fromMessages = messages.reversed().compactMap(\.runId)
        return ([source?.runId].compactMap { $0 } + fromMessages).filter { !$0.isEmpty && seen.insert($0).inserted }
    }

    // MARK: Views

    private func header(scripts: [ChatScriptRun], now: Date) -> some View {
        let p = theme.palette
        return HStack(spacing: 6) {
            Text("Scripts")
                .font(.system(size: theme.pointSize(.small), weight: .semibold))
                .foregroundStyle(p.text)
            Text("\(scripts.count)")
                .font(.system(size: theme.pointSize(.micro), design: .monospaced))
                .foregroundStyle(p.secondaryText)
                .padding(.horizontal, 6)
                .padding(.vertical, 2)
                .background(p.surface, in: Capsule())
            Spacer()
            Text(ccChatScriptHeaderSummary(scripts: scripts, nowEpoch: now.timeIntervalSince1970))
                .font(.system(size: theme.pointSize(.micro), design: .monospaced))
                .foregroundStyle(p.secondaryText)
        }
    }

    private func card(_ script: ChatScriptRun, title: String, defaultExpanded: String?, live: Bool, now: Date) -> some View {
        let expanded = (script.id == defaultExpanded) != toggled.contains(script.id)
        return ChatTurnInspectorScriptCard(
            script: script,
            title: title,
            expanded: expanded,
            live: live,
            now: now,
            onToggle: {
                withAnimation(.easeInOut(duration: 0.14)) {
                    if toggled.contains(script.id) {
                        toggled.remove(script.id)
                    } else {
                        toggled.insert(script.id)
                    }
                }
            }
        )
        .id(Self.anchorId(script.id))
    }
}

/// One script: a header that always shows how it ended (and the error, if it failed), and when
/// expanded its code, tool-call timing, logs and result.
private struct ChatTurnInspectorScriptCard: View {
    @Environment(\.vesperTheme) private var theme

    let script: ChatScriptRun
    let title: String
    let expanded: Bool
    let live: Bool
    let now: Date
    let onToggle: () -> Void

    @State private var copied = false

    var body: some View {
        let p = theme.palette
        let failedColor = theme.swiftUIColor("pill-blocked-fg", fallback: .red)
        let failed = script.status.failed()

        VStack(alignment: .leading, spacing: 10) {
            Button(action: onToggle) {
                VStack(alignment: .leading, spacing: 6) {
                    headerRow
                    if failed, let message = script.errorMessage() {
                        Text(script.errorLine().map { "\(message) · line \($0)" } ?? message)
                            .font(.system(size: theme.pointSize(.micro), design: .monospaced))
                            .foregroundStyle(p.secondaryText)
                            .lineLimit(expanded ? nil : 2)
                            .multilineTextAlignment(.leading)
                            .frame(maxWidth: .infinity, alignment: .leading)
                    }
                }
                .contentShape(Rectangle())
            }
            .buttonStyle(.plain)

            if expanded {
                if script.tainted {
                    ChatScriptUntrustedBadge(sources: script.taintSources, verbose: true)
                }
                codeSection
                if !script.calls.isEmpty {
                    callsSection
                }
                if !script.logs.isEmpty {
                    logsSection
                }
                if script.resultJson != nil || script.resultPreview != nil {
                    resultSection
                }
            }
        }
        .padding(10)
        .background(failed ? failedColor.opacity(0.05) : p.surface, in: RoundedRectangle(cornerRadius: 8))
        .overlay(RoundedRectangle(cornerRadius: 8).stroke(failed ? failedColor.opacity(0.55) : p.border))
    }

    private var headerRow: some View {
        let p = theme.palette
        let color = statusColor
        return HStack(spacing: 8) {
            statusIcon
            Text(title)
                .font(.system(size: theme.pointSize(.small), weight: .semibold))
                .foregroundStyle(p.text)
            Text(script.status.rawValue())
                .font(.system(size: theme.pointSize(.micro), weight: .medium, design: .monospaced))
                .foregroundStyle(color)
                .padding(.horizontal, 7)
                .padding(.vertical, 2)
                .background(color.opacity(0.14), in: Capsule())
            Spacer(minLength: 4)
            Text(ccChatScriptCardMeta(script: script, nowEpoch: now.timeIntervalSince1970))
                .font(.system(size: theme.pointSize(.micro), design: .monospaced))
                .foregroundStyle(p.secondaryText)
            Image(systemName: expanded ? "chevron.up" : "chevron.down")
                .font(.system(size: 10, weight: .semibold))
                .foregroundStyle(p.tertiaryText)
        }
    }

    @ViewBuilder
    private var statusIcon: some View {
        switch script.status {
        case .running:
            ChatPulsingStatusDot(color: theme.palette.accent, size: 8, active: live)
                .frame(width: 14)
        case .ok:
            Image(systemName: "checkmark.circle.fill")
                .foregroundStyle(statusColor)
        default:
            Image(systemName: "xmark.circle.fill")
                .foregroundStyle(statusColor)
        }
    }

    private var statusColor: Color {
        switch script.status {
        case .running: theme.palette.accent
        case .ok: theme.swiftUIColor("state-done", fallback: .green)
        default: theme.swiftUIColor("pill-blocked-fg", fallback: .red)
        }
    }

    // MARK: Sections

    private func sectionHeader(_ title: String, detail: String? = nil) -> some View {
        HStack(spacing: 6) {
            Text(title)
                .font(.system(size: theme.pointSize(.micro), weight: .semibold, design: .monospaced))
                .tracking(0.6)
                .foregroundStyle(theme.palette.tertiaryText)
            Spacer(minLength: 4)
            if let detail {
                Text(detail)
                    .font(.system(size: theme.pointSize(.micro), design: .monospaced))
                    .foregroundStyle(theme.palette.tertiaryText)
            }
        }
    }

    private var codeSection: some View {
        VStack(alignment: .leading, spacing: 6) {
            HStack(spacing: 6) {
                sectionHeader("CODE")
                Button(copied ? "Copied" : "Copy") {
                    NSPasteboard.general.clearContents()
                    NSPasteboard.general.setString(script.code, forType: .string)
                    copied = true
                    Task {
                        try? await Task.sleep(for: .seconds(1.5))
                        copied = false
                    }
                }
                .buttonStyle(.plain)
                .font(.system(size: theme.pointSize(.micro), weight: .medium))
                .foregroundStyle(theme.palette.accent)
                .disabled(script.code.isEmpty)
            }
            ChatScriptCodeView(code: script.code, errorLine: script.errorLine().map(Int.init))
        }
    }

    private var callsSection: some View {
        let chart = ccChatScriptTimingChart(script: script, nowEpoch: now.timeIntervalSince1970)
        return VStack(alignment: .leading, spacing: 6) {
            sectionHeader("TOOL CALLS", detail: ccChatScriptParallelismLabel(peakParallel: chart.peakParallel, maxParallel: script.maxParallel))
            ChatScriptTimingChartView(chart: chart, calls: script.calls)
        }
    }

    private var logsSection: some View {
        VStack(alignment: .leading, spacing: 6) {
            sectionHeader("LOGS", detail: ccChatScriptLogsLabel(count: Int64(script.logs.count)))
            sunken {
                VStack(alignment: .leading, spacing: 2) {
                    ForEach(Array(script.logs.enumerated()), id: \.offset) { _, line in
                        Text(line)
                            .font(.system(size: theme.pointSize(.micro), design: .monospaced))
                            .foregroundStyle(theme.palette.text)
                            .frame(maxWidth: .infinity, alignment: .leading)
                    }
                }
                .textSelection(.enabled)
            }
        }
    }

    private var resultSection: some View {
        VStack(alignment: .leading, spacing: 6) {
            sectionHeader("RESULT", detail: ccChatScriptResultLabel(resultBytes: script.resultBytes, truncated: script.truncated))
            if let result = script.resultJson {
                sunken { ChatScriptResultTreeView(json: result) }
            } else if let preview = script.resultPreview {
                // The server keeps at most 8 KB of a result; past that only its start survives.
                Text("Too large to keep whole: showing the start.")
                    .font(.system(size: theme.pointSize(.micro)))
                    .foregroundStyle(theme.palette.tertiaryText)
                sunken {
                    Text(preview)
                        .font(.system(size: theme.pointSize(.micro), design: .monospaced))
                        .foregroundStyle(theme.palette.text)
                        .textSelection(.enabled)
                        .frame(maxWidth: .infinity, alignment: .leading)
                }
            }
        }
    }

    private func sunken<Content: View>(@ViewBuilder _ content: () -> Content) -> some View {
        let p = theme.palette
        return content()
            .padding(.horizontal, 10)
            .padding(.vertical, 8)
            .frame(maxWidth: .infinity, alignment: .leading)
            .background(theme.swiftUIColor("surface-sunken", fallback: p.surface), in: RoundedRectangle(cornerRadius: 8))
            .overlay(RoundedRectangle(cornerRadius: 8).stroke(theme.swiftUIColor("border-subtle", fallback: p.border)))
    }
}

/// One bar per tool call, placed at the call's start on the script's timeline and as wide as it
/// ran, so parallel `Promise.all` calls read as overlapping bars.
private struct ChatScriptTimingChartView: View {
    @Environment(\.vesperTheme) private var theme

    let chart: ChatScriptInspectorLogic.TimingChart
    let calls: [ChatScriptCall]

    private let labelWidth: CGFloat = 132
    /// Room after the longest bar for its "380 ms" label.
    private let trailingRoom: CGFloat = 52
    private let rowHeight: CGFloat = 16

    var body: some View {
        let p = theme.palette
        let warm = theme.swiftUIColor("state-progress", fallback: .orange)
        let axisFont = Font.system(size: max(9, theme.pointSize(.micro) - 1), design: .monospaced)

        VStack(alignment: .leading, spacing: 6) {
            ForEach(chart.rows) { row in
                HStack(spacing: 8) {
                    Text(row.tool)
                        .font(.system(size: theme.pointSize(.micro), design: .monospaced))
                        .foregroundStyle(p.text)
                        .lineLimit(1)
                        .truncationMode(.middle)
                        .frame(width: labelWidth, alignment: .leading)
                    GeometryReader { geo in
                        let track = max(1, geo.size.width - trailingRoom)
                        HStack(spacing: 6) {
                            RoundedRectangle(cornerRadius: 3)
                                .fill(barColor(row, warm: warm))
                                .frame(width: max(3, row.width * track), height: rowHeight - 4)
                            Text(row.durationMs.map { taScriptFormatMs(ms: $0) } ?? "running")
                                .font(axisFont)
                                .foregroundStyle(p.secondaryText)
                                .fixedSize()
                        }
                        .offset(x: row.start * track)
                        .frame(height: geo.size.height)
                    }
                    .frame(height: rowHeight)
                }
                .help(callHelp(row))
            }

            HStack(spacing: 8) {
                HStack(spacing: 5) {
                    if chart.rows.contains(where: \.untrusted) {
                        RoundedRectangle(cornerRadius: 2)
                            .fill(warm)
                            .frame(width: 9, height: 9)
                        Text("untrusted source")
                            .font(axisFont)
                            .foregroundStyle(p.tertiaryText)
                    }
                }
                .frame(width: labelWidth, alignment: .leading)
                GeometryReader { geo in
                    let track = max(1, geo.size.width - trailingRoom)
                    ZStack(alignment: .topLeading) {
                        Rectangle()
                            .fill(p.border)
                            .frame(width: track, height: 1)
                        Text("0")
                            .font(axisFont)
                            .foregroundStyle(p.tertiaryText)
                            .offset(y: 3)
                        if let mid = chart.midTickMs, mid < chart.totalMs {
                            Text(taScriptFormatMs(ms: mid))
                                .font(axisFont)
                                .foregroundStyle(p.tertiaryText)
                                .fixedSize()
                                .position(x: CGFloat(mid) / CGFloat(chart.totalMs) * track, y: 10)
                        }
                        Text(taScriptFormatMs(ms: chart.totalMs))
                            .font(axisFont)
                            .foregroundStyle(p.tertiaryText)
                            .fixedSize()
                            .position(x: track, y: 10)
                    }
                }
                .frame(height: 18)
            }
        }
    }

    private func barColor(_ row: ChatScriptInspectorLogic.TimingRow, warm: Color) -> Color {
        if row.failed { return theme.swiftUIColor("pill-blocked-fg", fallback: .red) }
        if row.untrusted { return warm }
        return row.durationMs == nil ? theme.palette.accent.opacity(0.5) : theme.palette.accent
    }

    /// The call's clipped arguments and any error, on hover.
    private func callHelp(_ row: ChatScriptInspectorLogic.TimingRow) -> String {
        guard let call = calls.first(where: { $0.id == row.id }) else { return row.tool }
        return [call.args, call.error].compactMap { $0 }.joined(separator: "\n")
    }
}

/// A script's return value as a collapsible tree: containers show "[3 items]" until opened.
private struct ChatScriptResultTreeView: View {
    @Environment(\.vesperTheme) private var theme

    let json: String

    @State private var expanded: Set<String> = []

    var body: some View {
        let p = theme.palette
        VStack(alignment: .leading, spacing: 3) {
            ForEach(ccChatScriptJsonTreeRows(jsonText: json, expandedIds: Array(expanded))) { row in
                HStack(alignment: .firstTextBaseline, spacing: 5) {
                    switch row.content {
                    case .container(let summary, let isOpen):
                        Button {
                            if isOpen { expanded.remove(row.id) } else { expanded.insert(row.id) }
                        } label: {
                            HStack(alignment: .firstTextBaseline, spacing: 5) {
                                Text(isOpen ? "▾" : "▸")
                                    .foregroundStyle(p.tertiaryText)
                                keyText(row.key)
                                Text(summary)
                                    .foregroundStyle(p.tertiaryText)
                            }
                            .contentShape(Rectangle())
                        }
                        .buttonStyle(.plain)
                    case .scalar(let text, let kind):
                        // Keeps scalars aligned with siblings that have a disclosure arrow.
                        Text("▸").hidden()
                        keyText(row.key)
                        Text(text)
                            .foregroundStyle(scalarColor(kind))
                            .lineLimit(3)
                            .textSelection(.enabled)
                    }
                }
                .padding(.leading, CGFloat(row.depth) * 14)
                .frame(maxWidth: .infinity, alignment: .leading)
            }
        }
        .font(.system(size: theme.pointSize(.micro), design: .monospaced))
    }

    @ViewBuilder
    private func keyText(_ key: String?) -> some View {
        if let key {
            Text(key).foregroundStyle(theme.palette.accent)
        }
    }

    private func scalarColor(_ kind: ChatScriptInspectorLogic.JSONTreeRow.ScalarKind) -> Color {
        switch kind {
        case .string: theme.swiftUIColor("state-progress", fallback: .orange)
        case .number, .bool: theme.swiftUIColor("state-info", fallback: theme.palette.accent)
        case .null: theme.palette.tertiaryText
        }
    }
}
