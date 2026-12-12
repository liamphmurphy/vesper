import SwiftUI
import VesperCore

// MARK: - Live Micro-Indicators & Lightweight Thinking Markdown

/// Calm breathing sonar dot for active steps, running subagents, and live reasoning tails.
/// Respects Reduce Motion and window occlusion via `AnimationPolicy`.
struct ChatPulsingStatusDot: View {
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @Environment(\.vesperWindowVisible) private var windowVisible

    let color: Color
    var size: CGFloat = 7
    var active: Bool = true

    @State private var pulsing = false

    var body: some View {
        let shouldPulse = active && AnimationPolicy.shouldAnimate(
            working: true,
            context: AppPowerState.shared.animationContext(
                reduceMotion: reduceMotion,
                windowVisible: windowVisible
            )
        )

        ZStack {
            if shouldPulse {
                Circle()
                    .fill(color.opacity(pulsing ? 0 : 0.42))
                    .frame(width: size, height: size)
                    .scaleEffect(pulsing ? 2.2 : 0.9)
                    .animation(.easeOut(duration: 1.5).repeatForever(autoreverses: false), value: pulsing)
            }
            Circle()
                .fill(color)
                .frame(width: size, height: size)
        }
        .frame(width: size + 6, height: size + 6)
        .onAppear {
            if shouldPulse { pulsing = true }
        }
        .onChange(of: shouldPulse) { _, live in
            pulsing = live
        }
        .accessibilityHidden(true)
    }
}

/// Fast, selectable lightweight Markdown renderer for live and finished reasoning blocks.
/// Formats headings, bullets, bold/italic spans, and inline code without spawning full WebViews or TextKit layouts.
struct ChatLightweightMarkdownView: View {
    @Environment(\.vesperTheme) private var theme

    let text: String

    var body: some View {
        let p = theme.palette
        let lines = text.split(separator: "\n", omittingEmptySubsequences: false).map(String.init)

        VStack(alignment: .leading, spacing: 4) {
            ForEach(Array(lines.enumerated()), id: \.offset) { _, rawLine in
                let trimmed = rawLine.trimmingCharacters(in: .whitespaces)
                if trimmed.isEmpty {
                    Spacer(minLength: 2).frame(height: 2)
                } else if let heading = headingText(trimmed) {
                    Text(inlineAttributed(heading))
                        .font(.system(size: theme.pointSize(.small), weight: .semibold))
                        .foregroundStyle(p.text)
                        .fixedSize(horizontal: false, vertical: true)
                } else if let bullet = bulletText(trimmed) {
                    HStack(alignment: .firstTextBaseline, spacing: 6) {
                        Text("•")
                            .font(.system(size: theme.pointSize(.small), weight: .semibold))
                            .foregroundStyle(p.tertiaryText)
                        Text(inlineAttributed(bullet))
                            .font(.system(size: theme.pointSize(.small)))
                            .foregroundStyle(p.secondaryText)
                            .fixedSize(horizontal: false, vertical: true)
                    }
                } else {
                    Text(inlineAttributed(trimmed))
                        .font(.system(size: theme.pointSize(.small)))
                        .foregroundStyle(p.secondaryText)
                        .fixedSize(horizontal: false, vertical: true)
                }
            }
        }
        .textSelection(.enabled)
        .frame(maxWidth: .infinity, alignment: .leading)
    }

    private func headingText(_ line: String) -> String? {
        if line.hasPrefix("### ") { return String(line.dropFirst(4)) }
        if line.hasPrefix("## ") { return String(line.dropFirst(3)) }
        if line.hasPrefix("# ") { return String(line.dropFirst(2)) }
        if line.hasPrefix("**"), line.hasSuffix("**"), line.count > 4 {
            let inner = String(line.dropFirst(2).dropLast(2))
            if !inner.contains("**") { return inner }
        }
        return nil
    }

    private func bulletText(_ line: String) -> String? {
        if line.hasPrefix("- ") || line.hasPrefix("* ") {
            return String(line.dropFirst(2))
        }
        return nil
    }

    private func inlineAttributed(_ raw: String) -> AttributedString {
        Self.inlineAttributed(raw, theme: theme)
    }

    /// Lightweight inline Markdown (`code`, **bold**, *italic*) for live activity telemetry lines and reasoning blocks.
    static func inlineAttributed(_ raw: String, theme: ThemeTokens) -> AttributedString {
        let options = AttributedString.MarkdownParsingOptions(
            interpretedSyntax: .inlineOnlyPreservingWhitespace,
            failurePolicy: .returnPartiallyParsedIfPossible
        )
        guard var parsed = try? AttributedString(markdown: raw, options: options) else {
            return AttributedString(raw)
        }
        let monoFont = Font.system(size: max(10, theme.pointSize(.small) - 0.5), design: .monospaced)
        let codeBg = theme.swiftUIColor("surface-sunken", fallback: theme.palette.surface)
        for run in parsed.runs {
            if let intent = run.inlinePresentationIntent, intent.contains(.code) {
                parsed[run.range].font = monoFont
                parsed[run.range].backgroundColor = codeBg
            }
        }
        return parsed
    }
}

// MARK: - Live Target Ticker, Narration Banner & Subagent Swimlanes

/// Cross-sliding monospaced pill displaying the concrete file, pattern, command, or URL currently in flight.
private struct ChatTargetTickerView: View {
    @Environment(\.vesperTheme) private var theme
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    let kind: ActivitySceneKind
    let target: String
    let tint: Color

    var body: some View {
        let p = theme.palette
        HStack(spacing: 5) {
            Image(systemName: iconForKind(kind))
                .font(.system(size: 10, weight: .medium))
                .foregroundStyle(tint.opacity(0.9))
            Text(target)
                .font(.system(size: theme.pointSize(.micro), weight: .medium, design: .monospaced))
                .foregroundStyle(p.secondaryText)
                .lineLimit(1)
                .truncationMode(.middle)
        }
        .padding(.horizontal, 7)
        .padding(.vertical, 3)
        .background(
            theme.swiftUIColor("surface-sunken", fallback: p.surface),
            in: RoundedRectangle(cornerRadius: 5)
        )
        .overlay(
            RoundedRectangle(cornerRadius: 5)
                .stroke(theme.swiftUIColor("border-subtle", fallback: p.border), lineWidth: 1)
        )
        .id(target)
        .transition(
            reduceMotion
                ? .opacity
                : .asymmetric(
                    insertion: .move(edge: .bottom).combined(with: .opacity),
                    removal: .move(edge: .top).combined(with: .opacity)
                )
        )
    }

    private func iconForKind(_ kind: ActivitySceneKind) -> String {
        switch kind {
        case .readingCode, .writingCode, .writingReply: "doc.text"
        case .searchingCode: "magnifyingglass"
        case .tests: "checkmark.seal"
        case .build, .install: "hammer"
        case .terminal: "terminal"
        case .web, .webPage: "globe"
        case .wiki: "book"
        case .subagent: "person.2"
        case .script: "curlybraces"
        case .commit, .push, .pullRequest, .repoHistory, .github: "arrow.triangle.branch"
        case .image, .imageView: "photo"
        case .mail: "envelope"
        case .sheets: "tablecells"
        case .calendar: "calendar"
        case .meeting: "waveform"
        case .copilot: "cursorarrow.click"
        case .recall: "point.3.connected.trianglepath.dotted"
        case .warRoom: "person.3"
        case .eval: "chart.bar.xaxis"
        case .reader: "highlighter"
        case .skills: "wand.and.stars"
        case .machine: "desktopcomputer"
        default: "sparkle"
        }
    }
}

/// Inline callout pill for persona decision narrations (`New approach:` / `Surprise:`).
struct ChatNarrationCalloutView: View {
    @Environment(\.vesperTheme) private var theme

    let narration: ChatDecisionNarration
    /// The line is still streaming: its glyph pulses, and the newest words stay in view.
    var live: Bool = false

    var body: some View {
        let p = theme.palette
        let warmColor = theme.swiftUIColor("state-progress", fallback: .orange)
        let tagColor: Color = switch narration.tag {
        case .approach: p.accent
        case .surprise: warmColor
        case nil: p.secondaryText
        }
        let tagLabel: String? = switch narration.tag {
        case .approach: "New approach"
        case .surprise: "Surprise"
        case nil: nil
        }
        let tagIcon: String = switch narration.tag {
        case .approach: "arrow.triangle.branch"
        case .surprise: "sparkles"
        case nil: "quote.opening"
        }

        HStack(alignment: .firstTextBaseline, spacing: 6) {
            if let tagLabel {
                HStack(spacing: 3) {
                    glyph(tagIcon, color: tagColor)
                    Text(tagLabel)
                        .font(.system(size: theme.pointSize(.micro), weight: .semibold))
                }
                .foregroundStyle(tagColor)
                .padding(.horizontal, 6)
                .padding(.vertical, 2)
                .background(tagColor.opacity(0.14), in: Capsule())
            } else {
                glyph(tagIcon, color: p.tertiaryText)
            }
            Text(ChatLightweightMarkdownView.inlineAttributed(narration.text, theme: theme))
                .font(.system(size: theme.pointSize(.small)))
                .foregroundStyle(p.secondaryText)
                .lineLimit(4)
                .truncationMode(live ? .head : .tail)
                .fixedSize(horizontal: false, vertical: true)
                .textSelection(.enabled)
        }
        .padding(.horizontal, 8)
        .padding(.vertical, 5)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(tagColor.opacity(0.07), in: RoundedRectangle(cornerRadius: 7))
        .overlay(
            RoundedRectangle(cornerRadius: 7)
                .stroke(tagColor.opacity(0.22), lineWidth: 1)
        )
    }

    /// The pulsing dot while the line streams, its icon once said. Both share one fixed frame so
    /// settling doesn't reflow the text.
    private func glyph(_ icon: String, color: Color) -> some View {
        ZStack {
            if live {
                ChatPulsingStatusDot(color: color, size: 5)
            } else {
                Image(systemName: icon)
                    .font(.system(size: 9, weight: .semibold))
                    .foregroundStyle(color)
            }
        }
        .frame(width: 11, height: 11)
        .alignmentGuide(.firstTextBaseline) { $0[.bottom] - 1.5 }
    }
}

/// Live or finished parallel subagent swimlanes rendered directly inside the working card.
private struct ChatSubagentLanesView: View {
    @Environment(\.vesperTheme) private var theme

    let lanes: [ChatSubagentLane]
    let now: Date?
    let live: Bool

    var body: some View {
        let p = theme.palette
        let runningCount = lanes.filter { $0.state == .running }.count
        let queuedCount = lanes.filter { $0.state == .queued }.count
        let doneCount = lanes.filter { $0.state == .done }.count
        let failedCount = lanes.filter { $0.state == .failed }.count

        let summaryParts: [String] = {
            var parts: [String] = []
            if runningCount > 0 { parts.append("\(runningCount) running") }
            if queuedCount > 0 { parts.append("\(queuedCount) queued") }
            if doneCount > 0 { parts.append("\(doneCount) done") }
            if failedCount > 0 { parts.append("\(failedCount) failed") }
            return parts
        }()

        VStack(alignment: .leading, spacing: 6) {
            HStack(spacing: 6) {
                Image(systemName: "person.2.fill")
                    .font(.system(size: 10, weight: .semibold))
                    .foregroundStyle(runningCount > 0 ? p.accent : p.tertiaryText)
                Text("Subagents")
                    .font(.system(size: theme.pointSize(.micro), weight: .semibold))
                    .foregroundStyle(p.secondaryText)
                if !summaryParts.isEmpty {
                    Text("· \(summaryParts.joined(separator: " · "))")
                        .font(.system(size: theme.pointSize(.micro), design: .monospaced))
                        .foregroundStyle(p.tertiaryText)
                }
                Spacer(minLength: 4)
            }

            VStack(alignment: .leading, spacing: 4) {
                ForEach(lanes) { lane in
                    subagentLaneRow(lane, palette: p)
                }
            }
        }
    }

    private func subagentLaneRow(_ lane: ChatSubagentLane, palette p: NativePalette) -> some View {
        let doneColor = theme.swiftUIColor("state-done", fallback: .green)
        let failedColor = theme.swiftUIColor("pill-blocked-fg", fallback: .red)
        let conflictColor = theme.swiftUIColor("state-progress", fallback: .orange)
        let badgeFontSize = max(9, theme.pointSize(.micro) - 0.5)
        let elapsedMs: Int? = {
            if let dur = lane.durationMs { return dur }
            if lane.state == .running, let start = lane.startedAt, let now {
                return max(0, Int(((now.timeIntervalSince1970 - start) * 1000).rounded()))
            }
            return nil
        }()
        let activityLine: String? = {
            switch lane.state {
            case .queued:
                return "Waiting for worker slot…"
            case .running:
                if let target = lane.currentTarget, !target.isEmpty {
                    if let phrase = lane.currentStatus?.phrase {
                        return "\(phrase) · \(target)"
                    }
                    return target
                }
                return lane.currentStatus?.phrase ?? "Working…"
            case .done:
                if lane.toolCallCount > 0 {
                    return "\(lane.toolCallCount) tool \(lane.toolCallCount == 1 ? "call" : "calls")"
                }
                return "Completed"
            case .failed:
                return lane.error ?? "Failed"
            }
        }()

        return HStack(spacing: 7) {
            Group {
                switch lane.state {
                case .running:
                    ChatPulsingStatusDot(color: p.accent, size: 6, active: live)
                case .queued:
                    Image(systemName: "clock")
                        .font(.system(size: 10, weight: .medium))
                        .foregroundStyle(p.tertiaryText)
                        .frame(width: 12)
                case .done:
                    Image(systemName: "checkmark.circle.fill")
                        .font(.system(size: 11))
                        .foregroundStyle(doneColor)
                        .frame(width: 12)
                case .failed:
                    Image(systemName: "xmark.circle.fill")
                        .font(.system(size: 11))
                        .foregroundStyle(failedColor)
                        .frame(width: 12)
                }
            }

            Text(lane.displayName)
                .font(.system(size: theme.pointSize(.small), weight: lane.state == .running ? .medium : .regular))
                .foregroundStyle(lane.state == .failed ? failedColor : (lane.state == .running ? p.text : p.secondaryText))
                .lineLimit(1)

            if let tier = lane.tier, !tier.isEmpty {
                let tierColor = tierTint(tier, palette: p)
                Text(tier)
                    .font(.system(size: badgeFontSize, weight: .semibold, design: .monospaced))
                    .foregroundStyle(tierColor)
                    .padding(.horizontal, 5)
                    .padding(.vertical, 1)
                    .background(tierColor.opacity(0.13), in: Capsule())
            }

            if lane.isolated {
                Image(systemName: "arrow.triangle.branch")
                    .font(.system(size: badgeFontSize, weight: .semibold))
                    .foregroundStyle(p.secondaryText)
                    .padding(.horizontal, 4)
                    .padding(.vertical, 1.5)
                    .background(p.secondaryText.opacity(0.11), in: Capsule())
                    .help("Isolated git worktree")
            }

            if let activityLine {
                Text(activityLine)
                    .font(.system(size: theme.pointSize(.micro), design: lane.state == .running && lane.currentTarget != nil ? .monospaced : .default))
                    .foregroundStyle(lane.state == .failed ? failedColor.opacity(0.85) : p.tertiaryText)
                    .lineLimit(1)
                    .truncationMode(.middle)
            }

            Spacer(minLength: 6)

            if lane.state == .done && lane.hasDiffStats {
                HStack(spacing: 3) {
                    Text("+\(lane.linesAdded)")
                        .foregroundStyle(doneColor)
                    Text("-\(lane.linesRemoved)")
                        .foregroundStyle(failedColor)
                }
                .font(.system(size: badgeFontSize, weight: .semibold, design: .monospaced))
                .monospacedDigit()
                .padding(.horizontal, 5)
                .padding(.vertical, 1)
                .background(p.secondaryText.opacity(0.09), in: Capsule())
                .help("\(lane.filesChanged) \(lane.filesChanged == 1 ? "file" : "files") changed")
            }

            if lane.hasMergeConflict {
                let conflictLabel = lane.conflictFiles.isEmpty
                    ? "conflict"
                    : "conflict (\(lane.conflictFiles.count))"
                let conflictTooltip = lane.conflictFiles.isEmpty
                    ? "Merge conflict"
                    : "Merge conflicts:\n" + lane.conflictFiles.joined(separator: "\n")
                HStack(spacing: 3) {
                    Image(systemName: "exclamationmark.triangle.fill")
                        .font(.system(size: max(8.5, badgeFontSize - 0.5), weight: .semibold))
                    Text(conflictLabel)
                        .font(.system(size: badgeFontSize, weight: .semibold, design: .monospaced))
                }
                .foregroundStyle(conflictColor)
                .padding(.horizontal, 5)
                .padding(.vertical, 1)
                .background(conflictColor.opacity(0.14), in: Capsule())
                .help(conflictTooltip)
            }

            if let elapsedMs, elapsedMs >= 1000 {
                Text(ChatTurnActivity.formatSpan(ms: elapsedMs))
                    .font(.system(size: theme.pointSize(.micro), design: .monospaced))
                    .monospacedDigit()
                    .foregroundStyle(p.tertiaryText)
            }
        }
        .padding(.horizontal, 8)
        .padding(.vertical, 4)
        .background(
            lane.state == .running
                ? p.accent.opacity(0.06)
                : theme.swiftUIColor("surface-sunken", fallback: p.surface).opacity(0.6),
            in: RoundedRectangle(cornerRadius: 6)
        )
    }

    private func tierTint(_ tier: String, palette p: NativePalette) -> Color {
        switch tier.lowercased() {
        case "fast": theme.swiftUIColor("state-done", fallback: p.secondaryText)
        case "deep": theme.swiftUIColor("state-progress", fallback: .orange)
        default: p.accent
        }
    }
}

// MARK: - Finished Working Card in History

/// What the live working card leaves behind in chat history once a turn finishes (or stops/fails):
/// a compact one-line strip ("Worked for 2m 14s · Thought for 32s · 7 steps") that expands in place to show the
/// turn's steps and any subagent lanes, plus an inline collapsible thinking disclosure block when `showLiveThinking` is on.
struct ChatTurnStepsCardView: View {
    @Environment(NativeScreenContext.self) private var context
    @AppStorage(ChatLiveThinkingPreference.defaultsKey) private var showLiveThinking = false

    let chatId: String
    let runId: String
    let outcome: ChatTurnOutcome
    let since: String?
    let until: String?
    let end: TimeInterval?
    var personaId: String? = nil
    var morphId: String? = nil
    var morphNamespace: Namespace.ID? = nil

    var body: some View {
        let events = context.store.entry(API.listRunEvents(id: runId)).data?.events ?? []
        let turn = ChatTurnActivity.finishedTurn(
            runId: runId,
            events: events,
            outcome: outcome,
            since: since,
            until: until,
            end: end
        )
        let showThinking = showLiveThinking && !turn.thinkingBlocks.isEmpty
        if showThinking || !turn.steps.isEmpty || !turn.memoryDiffs.isEmpty || turn.recalledContext != nil {
            VStack(alignment: .leading, spacing: 6) {
                if !turn.steps.isEmpty {
                    let card = ChatFinishedTurnCardView(turn: turn, outcome: outcome)
                    if let morphId, let morphNamespace {
                        card.matchedGeometryEffect(id: morphId, in: morphNamespace, isSource: false)
                    } else {
                        card
                    }
                }
                if let recalled = turn.recalledContext, !recalled.items.isEmpty {
                    ChatRecalledContextPillsView(chatId: chatId, recalled: recalled)
                }
                if showThinking {
                    ChatFinishedThinkingDisclosureView(
                        blocks: turn.thinkingBlocks,
                        thinkingDurationMs: turn.thinkingDurationMs
                    )
                }
                if !turn.memoryDiffs.isEmpty {
                    ChatMemoryDiffPillsView(diffs: turn.memoryDiffs, personaId: personaId)
                }
            }
        }
    }
}

/// Renders a finished working card with persona identity for turns that ended without a reply
/// (failed or stopped/interrupted). Renders nothing if the turn did no tool work and has no visible thinking.
struct ChatEndedTurnSectionView: View {
    @Environment(NativeScreenContext.self) private var context
    @Environment(\.vesperTheme) private var theme
    @AppStorage(ChatLiveThinkingPreference.defaultsKey) private var showLiveThinking = false

    let runId: String
    let ended: ChatEndedTurn
    let personaId: String?
    let speakerName: String
    var avatarSize: AppearanceChatAvatarSize? = nil

    var body: some View {
        let resolvedAvatarSize = avatarSize ?? theme.chatAvatarSize
        let events = context.store.entry(API.listRunEvents(id: runId)).data?.events ?? []
        let turn = ChatTurnActivity.finishedTurn(
            runId: runId,
            events: events,
            outcome: ended.outcome,
            since: ended.since,
            until: ended.until,
            end: ended.end
        )
        let showThinking = showLiveThinking && !turn.thinkingBlocks.isEmpty

        if showThinking || !turn.steps.isEmpty {
            HStack(alignment: .top, spacing: resolvedAvatarSize.gutterSpacing) {
                WorkPersonaAvatarView(
                    id: personaId,
                    handle: nil,
                    name: speakerName,
                    size: resolvedAvatarSize.points,
                    preferCharacter: true
                )
                VStack(alignment: .leading, spacing: 6) {
                    Text(speakerName)
                        .font(.system(size: theme.pointSize(.body), weight: .semibold))
                        .foregroundStyle(theme.palette.text)
                    if showThinking {
                        ChatFinishedThinkingDisclosureView(
                            blocks: turn.thinkingBlocks,
                            thinkingDurationMs: turn.thinkingDurationMs
                        )
                    }
                    if !turn.steps.isEmpty {
                        ChatFinishedTurnCardView(turn: turn, outcome: ended.outcome)
                    }
                }
                .frame(maxWidth: .infinity, alignment: .leading)
            }
        }
    }
}

/// Clean collapsible disclosure block for a finished turn's reasoning blocks when `showLiveThinking` is on.
struct ChatFinishedThinkingDisclosureView: View {
    @Environment(\.vesperTheme) private var theme

    let blocks: [ChatThinkingBlock]
    let thinkingDurationMs: Int?

    @State private var isExpanded = false

    var body: some View {
        let p = theme.palette
        let title: String = {
            if let ms = thinkingDurationMs, ms >= 1000 {
                return "Thought for \(ChatTurnActivity.formatSpan(ms: ms))"
            }
            return "Thinking"
        }()

        VStack(alignment: .leading, spacing: 0) {
            Button {
                withAnimation(.easeInOut(duration: 0.15)) {
                    isExpanded.toggle()
                }
            } label: {
                HStack(spacing: 7) {
                    Image(systemName: "brain.head.profile")
                        .imageScale(.small)
                        .foregroundStyle(p.tertiaryText)
                    Text(title)
                        .font(.system(size: theme.pointSize(.small), weight: .medium))
                        .foregroundStyle(p.secondaryText)
                        .lineLimit(1)
                    if blocks.count > 1 {
                        Text("· \(blocks.count) blocks")
                            .font(.system(size: theme.pointSize(.micro)))
                            .foregroundStyle(p.tertiaryText)
                    }
                    Spacer(minLength: 12)
                    HStack(spacing: 4) {
                        Text(isExpanded ? "Hide" : "Show")
                        Image(systemName: isExpanded ? "chevron.up" : "chevron.down")
                            .font(.system(size: 9, weight: .semibold))
                    }
                    .font(.system(size: theme.pointSize(.micro)))
                    .foregroundStyle(p.tertiaryText)
                }
                .padding(.horizontal, 12)
                .padding(.vertical, 7)
                .contentShape(Rectangle())
            }
            .buttonStyle(.plain)

            if isExpanded {
                Divider()
                ScrollView {
                    VStack(alignment: .leading, spacing: 10) {
                        ForEach(Array(blocks.enumerated()), id: \.element.id) { idx, block in
                            if idx > 0 {
                                Divider()
                            }
                            ChatLightweightMarkdownView(text: block.text)
                        }
                    }
                    .padding(.horizontal, 12)
                    .padding(.vertical, 10)
                }
                .frame(maxHeight: 280)
            }
        }
        .background(theme.swiftUIColor("surface-sunken", fallback: p.surface), in: RoundedRectangle(cornerRadius: 12))
        .overlay(RoundedRectangle(cornerRadius: 12).stroke(p.border))
    }
}

/// Live inline reasoning teleprompter shown under the running turn when `showLiveThinking` is enabled.
struct ChatLiveThinkingStreamView: View {
    @Environment(\.vesperTheme) private var theme

    let blocks: [ChatThinkingBlock]
    let activeDetail: String?
    let isActivelyThinking: Bool
    let thinkingDurationMs: Int

    @State private var isExpanded = true

    var body: some View {
        let p = theme.palette
        let headerTitle = isActivelyThinking ? "Thinking…" : "Thought"

        VStack(alignment: .leading, spacing: 0) {
            Button {
                withAnimation(.easeInOut(duration: 0.15)) {
                    isExpanded.toggle()
                }
            } label: {
                HStack(spacing: 7) {
                    Image(systemName: "brain.head.profile")
                        .imageScale(.small)
                        .foregroundStyle(isActivelyThinking ? p.accent : p.tertiaryText)
                    Text(headerTitle)
                        .font(.system(size: theme.pointSize(.small), weight: .semibold))
                        .foregroundStyle(isActivelyThinking ? p.text : p.secondaryText)
                    if thinkingDurationMs >= 1000 {
                        Text(ChatTurnActivity.formatSpan(ms: thinkingDurationMs))
                            .font(.system(size: theme.pointSize(.micro), design: .monospaced))
                            .monospacedDigit()
                            .foregroundStyle(p.tertiaryText)
                    }
                    if !isExpanded, let activeDetail, !activeDetail.isEmpty {
                        Text("· \(activeDetail)")
                            .font(.system(size: theme.pointSize(.micro)))
                            .foregroundStyle(p.tertiaryText)
                            .lineLimit(1)
                    }
                    Spacer(minLength: 8)
                    Image(systemName: isExpanded ? "chevron.up" : "chevron.down")
                        .font(.system(size: 9, weight: .semibold))
                        .foregroundStyle(p.tertiaryText)
                }
                .padding(.horizontal, 12)
                .padding(.vertical, 7)
                .contentShape(Rectangle())
            }
            .buttonStyle(.plain)

            if isExpanded {
                Divider()
                ScrollViewReader { proxy in
                    ScrollView {
                        VStack(alignment: .leading, spacing: 10) {
                            ForEach(Array(blocks.enumerated()), id: \.element.id) { idx, block in
                                if idx > 0 {
                                    Divider()
                                }
                                ChatLightweightMarkdownView(text: block.text)
                            }
                            if isActivelyThinking {
                                HStack(spacing: 6) {
                                    ChatPulsingStatusDot(color: p.accent, size: 5, active: true)
                                    Text(activeDetail?.isEmpty == false ? activeDetail! : "Reasoning…")
                                        .font(.system(size: theme.pointSize(.small)))
                                        .italic()
                                        .foregroundStyle(p.tertiaryText)
                                        .lineLimit(2)
                                }
                                .id("live-thinking-tail")
                            }
                        }
                        .padding(.horizontal, 12)
                        .padding(.top, blocks.count > 1 ? 14 : 8)
                        .padding(.bottom, 10)
                    }
                    .frame(maxHeight: 196)
                    // Soft top-edge teleprompter fade when reasoning history scrolls upward.
                    .mask {
                        if blocks.isEmpty {
                            Color.black
                        } else {
                            VStack(spacing: 0) {
                                LinearGradient(
                                    colors: [.clear, .black],
                                    startPoint: .top,
                                    endPoint: .bottom
                                )
                                .frame(height: 18)
                                Color.black
                            }
                        }
                    }
                    .onChange(of: blocks.count) { _, _ in
                        withAnimation(.easeOut(duration: 0.2)) {
                            if isActivelyThinking {
                                proxy.scrollTo("live-thinking-tail", anchor: .bottom)
                            } else if let last = blocks.last {
                                proxy.scrollTo(last.id, anchor: .bottom)
                            }
                        }
                    }
                }
            }
        }
        .background(theme.swiftUIColor("surface-sunken", fallback: p.surface).opacity(0.85), in: RoundedRectangle(cornerRadius: 12))
        .overlay(
            RoundedRectangle(cornerRadius: 12)
                .stroke(isActivelyThinking ? p.accent.opacity(0.35) : p.border)
        )
    }
}

struct ChatFinishedTurnCardView: View {
    @Environment(\.vesperTheme) private var theme
    @Environment(\.chatRollbackAction) private var envRollbackAction

    let turn: ChatFinishedTurn
    let outcome: ChatTurnOutcome
    var onRollback: (@MainActor () -> Void)? = nil

    @State private var isExpanded: Bool
    @State private var showAllEarlier = false

    init(turn: ChatFinishedTurn, outcome: ChatTurnOutcome, onRollback: (@MainActor () -> Void)? = nil) {
        self.turn = turn
        self.outcome = outcome
        self.onRollback = onRollback
        self._isExpanded = State(initialValue: outcome == .failed)
    }

    var body: some View {
        let p = theme.palette
        let failureFold = outcome == .failed && !showAllEarlier
            ? ChatTurnActivity.foldStepsFromFailure(turn.steps)
            : (earlier: 0, shown: turn.steps)
        let summary = ChatTurnActivity.finishedSummary(
            outcome: outcome,
            stepCount: turn.steps.count,
            durationMs: turn.durationMs,
            thinkingDurationMs: turn.thinkingDurationMs
        )

        VStack(alignment: .leading, spacing: 6) {
            VStack(alignment: .leading, spacing: 0) {
                Button {
                    withAnimation(.easeInOut(duration: 0.15)) {
                        isExpanded.toggle()
                    }
                } label: {
                    HStack(spacing: 8) {
                        Image(systemName: outcomeIcon)
                            .imageScale(.small)
                            .foregroundStyle(outcomeColor(palette: p))
                        Text(summary)
                            .font(.system(size: theme.pointSize(.small)))
                            .foregroundStyle(p.secondaryText)
                            .lineLimit(1)
                        if !turn.subagents.isEmpty {
                            Text("· \(turn.subagents.count) \(turn.subagents.count == 1 ? "worker" : "workers")")
                                .font(.system(size: theme.pointSize(.micro), design: .monospaced))
                                .foregroundStyle(p.tertiaryText)
                        }
                        Spacer(minLength: 12)
                        if let rollback = onRollback ?? envRollbackAction, turn.steps.contains(where: {
                            switch $0.sceneKind {
                            case .writingCode, .terminal, .wiki, .commit, .install: true
                            default: false
                            }
                        }) {
                            Button {
                                rollback()
                            } label: {
                                Label("Roll back", systemImage: "arrow.uturn.backward")
                                    .font(.system(size: theme.pointSize(.micro), weight: .medium))
                                    .foregroundStyle(Color.orange)
                                    .padding(.horizontal, 7)
                                    .padding(.vertical, 2)
                                    .background(Color.orange.opacity(0.12), in: Capsule())
                            }
                            .buttonStyle(.plain)
                        }
                        HStack(spacing: 4) {
                            Text(isExpanded ? "Hide steps" : "Show steps")
                            Image(systemName: isExpanded ? "chevron.up" : "chevron.down")
                                .font(.system(size: 9, weight: .semibold))
                        }
                        .font(.system(size: theme.pointSize(.micro)))
                        .foregroundStyle(p.tertiaryText)
                    }
                    .padding(.horizontal, 12)
                    .padding(.vertical, 8)
                    .contentShape(Rectangle())
                }
                .buttonStyle(.plain)

                if isExpanded {
                    Divider()
                    VStack(alignment: .leading, spacing: 8) {
                        VStack(alignment: .leading, spacing: 5) {
                            if failureFold.earlier > 0 {
                                Button("Show \(failureFold.earlier) earlier step\(failureFold.earlier == 1 ? "" : "s")") {
                                    showAllEarlier = true
                                }
                                .buttonStyle(.plain)
                                .font(.system(size: theme.pointSize(.micro)))
                                .foregroundStyle(p.accent)
                            }
                            ForEach(failureFold.shown, id: \.key) { step in
                                VStack(alignment: .leading, spacing: 3) {
                                    ChatTurnStepRowView(step: step, live: false)
                                    if let script = turn.script(for: step) {
                                        // Aligned with the row's title, past its status icon.
                                        ChatScriptStepDetailView(script: script)
                                            .padding(.leading, 20)
                                    }
                                }
                            }
                        }

                        if !turn.subagents.isEmpty {
                            Divider()
                            ChatSubagentLanesView(lanes: turn.subagents, now: nil, live: false)
                        }
                    }
                    .padding(.horizontal, 12)
                    .padding(.vertical, 8)
                }
            }
            .background(theme.swiftUIColor("surface-sunken", fallback: p.surface), in: RoundedRectangle(cornerRadius: 12))
            .overlay(
                RoundedRectangle(cornerRadius: 12)
                    .stroke(outcome == .failed ? theme.swiftUIColor("pill-blocked-fg", fallback: .red).opacity(0.4) : p.border)
            )

            if outcome == .stopped {
                Text("Stopped before it replied.")
                    .font(.system(size: theme.pointSize(.micro)))
                    .italic()
                    .foregroundStyle(p.tertiaryText)
            }
        }
    }

    private var outcomeIcon: String {
        switch outcome {
        case .done: "checkmark.circle.fill"
        case .failed: "xmark.circle.fill"
        case .stopped: "pause.circle.fill"
        }
    }

    private func outcomeColor(palette p: NativePalette) -> Color {
        switch outcome {
        case .done: theme.swiftUIColor("state-done", fallback: .green)
        case .failed: theme.swiftUIColor("pill-blocked-fg", fallback: .red)
        case .stopped: p.tertiaryText
        }
    }
}

struct ChatTurnStepRowView: View {
    @Environment(\.vesperTheme) private var theme

    let step: ChatTurnStep
    var live: Bool = true

    var body: some View {
        let p = theme.palette
        let doneColor = theme.swiftUIColor("state-done", fallback: .green)
        let failedColor = theme.swiftUIColor("pill-blocked-fg", fallback: .red)
        let warmColor = theme.swiftUIColor("state-progress", fallback: .orange)

        VStack(alignment: .leading, spacing: 3) {
            HStack(spacing: 6) {
                Group {
                    if step.state == .active && live {
                        ChatPulsingStatusDot(color: p.accent, size: 6, active: true)
                            .frame(width: 14)
                    } else {
                        Image(systemName: stepIcon(step.state))
                            .imageScale(.small)
                            .foregroundStyle(stepColor(step.state, palette: p, doneColor: doneColor, failedColor: failedColor))
                            .frame(width: 14)
                    }
                }
                Text(step.title)
                    .font(.system(size: theme.pointSize(.small), weight: step.state == .active ? .medium : .regular))
                    .foregroundStyle(step.state == .planned ? p.tertiaryText : (step.state == .active ? p.text : p.secondaryText))
                    .lineLimit(1)
                if let detail = step.detail, !detail.isEmpty {
                    Text(detail)
                        .font(.system(size: theme.pointSize(.micro), design: .monospaced))
                        // A failed script's detail is its error ("runtime_error · line 3").
                        .foregroundStyle(step.scriptId != nil && step.state == .failed ? failedColor : p.tertiaryText)
                        .lineLimit(1)
                        .truncationMode(.middle)
                }
                if step.state != .active, let started = step.startedAt, let ended = step.endedAt {
                    let ms = Int((ended - started) * 1000)
                    if ms >= 1000 {
                        Spacer(minLength: 6)
                        Text(ChatTurnActivity.formatSpan(ms: ms))
                            .font(.system(size: theme.pointSize(.micro), design: .monospaced))
                            .monospacedDigit()
                            .foregroundStyle(p.tertiaryText)
                    }
                }
            }

            if let intent = step.intent, !intent.isEmpty {
                HStack(alignment: .firstTextBaseline, spacing: 5) {
                    if let tag = step.tag {
                        let color = tag == .approach ? p.accent : warmColor
                        Text(tag == .approach ? "New approach" : "Surprise")
                            .font(.system(size: max(9, theme.pointSize(.micro) - 0.5), weight: .semibold))
                            .foregroundStyle(color)
                            .padding(.horizontal, 5)
                            .padding(.vertical, 1)
                            .background(color.opacity(0.14), in: Capsule())
                    }
                    Text(intent)
                        .font(.system(size: theme.pointSize(.micro)))
                        .foregroundStyle(p.tertiaryText)
                        .lineLimit(2)
                }
                .padding(.leading, 20)
            }
        }
    }

    private func stepIcon(_ state: ChatStepState) -> String {
        switch state {
        case .done: "checkmark.circle.fill"
        case .active: "circle.dotted"
        case .failed: "xmark.circle.fill"
        case .planned: "circle"
        }
    }

    private func stepColor(_ state: ChatStepState, palette p: NativePalette, doneColor: Color, failedColor: Color) -> Color {
        switch state {
        case .done: doneColor
        case .active: p.accent
        case .failed: failedColor
        case .planned: p.tertiaryText
        }
    }
}

// MARK: - Responsive Diorama / Telemetry Split Layout

/// Width-threshold split layout for `[stage, divider, telemetry]` inside `ChatLiveActivityCardView`.
///
/// Unlike `ViewThatFits(in: .horizontal)`—which queries ideal unwrapped text width and falsely
/// stacks whenever a multi-line opening sentence or narration is wider than the card—this layout
/// decides solely from the container's proposed width, keeping a single `ActivitySceneView` identity
/// across resizes and stretching the diorama backdrop edge-to-edge in narrow Docked Chat panes.
struct ChatLiveStageSplitLayout: Layout {
    var breakpoint: CGFloat = 400
    var sideStageWidth: CGFloat = 136
    var minSideHeight: CGFloat = 76
    var stackedStageHeight: CGFloat = 64
    var dividerThickness: CGFloat = 1

    func isStacked(forWidth width: CGFloat?) -> Bool {
        guard let width, width.isFinite else { return false }
        return width < breakpoint
    }

    func sizeThatFits(
        proposal: ProposedViewSize,
        subviews: Subviews,
        cache: inout ()
    ) -> CGSize {
        guard subviews.count == 3 else { return .zero }
        let telemetry = subviews[2]

        if isStacked(forWidth: proposal.width), let width = proposal.width {
            let telemetrySize = telemetry.sizeThatFits(ProposedViewSize(width: width, height: nil))
            return CGSize(
                width: width,
                height: stackedStageHeight + dividerThickness + telemetrySize.height
            )
        }

        let finiteWidth: CGFloat? = proposal.width.flatMap { $0.isFinite ? $0 : nil }
        let telemetryProposedWidth = finiteWidth.map { max(1, $0 - sideStageWidth - dividerThickness) }
        let telemetrySize = telemetry.sizeThatFits(ProposedViewSize(width: telemetryProposedWidth, height: nil))
        let totalWidth = finiteWidth ?? (sideStageWidth + dividerThickness + telemetrySize.width)
        let totalHeight = max(minSideHeight, telemetrySize.height)
        return CGSize(width: totalWidth, height: totalHeight)
    }

    func placeSubviews(
        in bounds: CGRect,
        proposal: ProposedViewSize,
        subviews: Subviews,
        cache: inout ()
    ) {
        guard subviews.count == 3 else { return }
        let stage = subviews[0]
        let divider = subviews[1]
        let telemetry = subviews[2]

        if isStacked(forWidth: bounds.width) {
            stage.place(
                at: CGPoint(x: bounds.minX, y: bounds.minY),
                anchor: .topLeading,
                proposal: ProposedViewSize(width: bounds.width, height: stackedStageHeight)
            )
            divider.place(
                at: CGPoint(x: bounds.minX, y: bounds.minY + stackedStageHeight),
                anchor: .topLeading,
                proposal: ProposedViewSize(width: bounds.width, height: dividerThickness)
            )
            let telemetryHeight = max(0, bounds.height - stackedStageHeight - dividerThickness)
            telemetry.place(
                at: CGPoint(x: bounds.minX, y: bounds.minY + stackedStageHeight + dividerThickness),
                anchor: .topLeading,
                proposal: ProposedViewSize(width: bounds.width, height: telemetryHeight)
            )
            return
        }

        stage.place(
            at: CGPoint(x: bounds.minX, y: bounds.minY),
            anchor: .topLeading,
            proposal: ProposedViewSize(width: sideStageWidth, height: bounds.height)
        )
        divider.place(
            at: CGPoint(x: bounds.minX + sideStageWidth, y: bounds.minY),
            anchor: .topLeading,
            proposal: ProposedViewSize(width: dividerThickness, height: bounds.height)
        )
        let telemetryWidth = max(1, bounds.width - sideStageWidth - dividerThickness)
        let telemetrySize = telemetry.sizeThatFits(ProposedViewSize(width: telemetryWidth, height: nil))
        let telemetryHeight = min(bounds.height, telemetrySize.height)
        let telemetryY = bounds.minY + max(0, (bounds.height - telemetryHeight) * 0.5)
        telemetry.place(
            at: CGPoint(x: bounds.minX + sideStageWidth + dividerThickness, y: telemetryY),
            anchor: .topLeading,
            proposal: ProposedViewSize(width: telemetryWidth, height: telemetryHeight)
        )
    }
}

// MARK: - Isolated Live Work / Thinking Cockpit Card

/// Redesigned live working visualization card:
/// - Message-row-aligned persona gutter (configurable animated character in the reply avatar lane + phase pill + 1s timer)
/// - Single unified glass-cockpit container with a flush 60fps lit mini-diorama stage on the left
/// - Concrete monospaced target ticker, decision narration banners (`New approach:` / `Surprise:`),
///   live parallel subagent swimlanes, smart plan deduplication, and lightweight Markdown thinking teleprompter
/// - Driven by SSE `run.events` invalidation with a 1s local clock tick and 8s fallback safety refetch
struct ChatLiveActivityCardView: View {
    @Environment(NativeScreenContext.self) private var context
    @Environment(\.vesperTheme) private var theme
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @AppStorage(ChatLiveThinkingPreference.defaultsKey) private var showLiveThinking = false

    let chatId: String
    let runId: String?
    let since: String?
    let waitingForMessages: Bool
    let speaker: API.PersonaSummary?
    var personas: [API.Persona] = []
    let fallbackSpeakerName: String
    var isStopping: Bool = false
    /// True during the brief atomic handoff window after `session.state` flips idle while
    /// `listChatMessages` is still returning the persisted reply row.
    var isSettling: Bool = false
    /// The host pins this turn's plan above its composer, so the card can leave plan steps out.
    var pinsPlanBar: Bool = false
    /// Omit inline ` ```map ` cards and placeholders because the host renders them on a main map canvas.
    var suppressInlineMaps: Bool = false
    /// True once `request_push` has created a live/staging push card for this turn, so the
    /// standalone Stage-1 PR gates card hands off cleanly without ever rendering twice.
    var hasLivePushRequest: Bool = false
    var morphId: String? = nil
    var morphNamespace: Namespace.ID? = nil
    var avatarSize: AppearanceChatAvatarSize? = nil
    /// When the person opened this chat, so streamed text already in progress shows without replaying.
    let chatEnteredAt: Date
    /// Called as the turn's streamed text grows, so the transcript can stay pinned to the bottom.
    var onLiveTextGrowth: @MainActor () -> Void = {}

    @State private var watchedKey: QueryKey?
    @State private var now = Date()
    @State private var showAllSteps = false
    @State private var ribbonStepsExpanded = false
    @State private var cancellingTurn = false

    /// Fallback refetch interval when SSE `run.events` has been quiet; normal updates arrive immediately via SSE.
    private static let sseFallbackStaleSeconds: TimeInterval = 8.0

    private var runEventsRequest: APIRequest<API.RunEventList>? {
        guard let runId, !runId.isEmpty else { return nil }
        return ChatTurnActivity.liveEventsRequest(runId: runId, since: since)
    }

    var body: some View {
        let p = theme.palette
        let entry = runEventsRequest.map { context.store.entry($0) }
        let persistedEvents = waitingForMessages ? [] : (entry?.data?.events ?? []).map(ChatRunEvent.init)
        let mergedEvents = waitingForMessages ? [] : context.chatStreams.mergedEvents(persisted: persistedEvents, runId: runId)
        let activity = ChatTurnActivity.fold(events: mergedEvents, since: since, now: now)
        let speakerName = speaker?.name ?? fallbackSpeakerName
        let folded = ChatTurnActivity.foldSteps(activity.steps)
        let displaySteps = showAllSteps ? activity.steps : folded.shown
        // Observed by `ChatTranscriptProposalsSlot`; these endpoints list pending approvals.
        let awaiting = ChatCardDisplay.hasPendingChatApprovals(
            toolApprovals: context.store.entry(API.listChatToolApprovals(id: chatId)).data?.approvals ?? [],
            connectorApprovals: context.store.entry(API.listConnectorApprovals(id: chatId)).data?.approvals ?? [],
            secretApprovals: context.store.entry(API.listApiSecretApprovals(id: chatId)).data?.approvals ?? [],
            vmDepRequests: context.store.entry(API.listChatVMDependencies(id: chatId)).data?.requests ?? []
        )
        // Read only segment-boundary booleans from `ChatStreamingTurn` (never `rawTextRevision`),
        // so tokens don't re-fold run events while still letting every harness signal live drafting.
        let streamTurn = chatLiveStream(context, chatId: chatId, runId: runId)
        let isDraftingProse = streamTurn?.isDraftingProse == true
        let hasVisibleText = (streamTurn?.hasAnyText == true)
            || (activity.openingLine?.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty == false)
        let effectiveSceneKind: ActivitySceneKind = (isDraftingProse || isSettling) && activity.timingPhase != .tool && activity.status.kind == .thinking
            ? .writingReply
            : activity.status.kind
        let characterState = CharacterState.forActivity(effectiveSceneKind, awaiting: awaiting)
        let sandboxPrep: SandboxPrepState? = mergedEvents.isEmpty && !isStopping && !isSettling ? context.sandboxPrep : nil
        let liveTimerMs = activity.phaseElapsedMs ?? activity.elapsedMs
        let stageTint: Color = {
            if let sandboxPrep {
                return sandboxPrep.stage == .failed
                    ? theme.swiftUIColor("state-blocked", fallback: .red)
                    : theme.swiftUIColor("state-human", fallback: .orange)
            }
            return resolvedStageTint(
                activity: activity,
                awaiting: awaiting,
                palette: p
            )
        }()
        let phaseBadge: String = {
            if let sandboxPrep {
                return sandboxPrep.stage == .failed ? "Sandbox failed" : "Waiting for sandbox"
            }
            return resolvedPhaseBadge(activity: activity, awaiting: awaiting, isDraftingProse: isDraftingProse)
        }()
        let alertNotices = activity.runnerNotices.filter { $0.tone == .warning || $0.tone == .danger }
        let isQuietOrStuck = activity.liveness?.isQuiet == true || activity.quiet
        let showLivePRGatePipeline = activity.prGateLive != nil && !hasLivePushRequest && activity.prGateStaging == nil
        let canCompactToRibbon = ChatLiveCaptionLogic.shouldCompactBottomDiorama(
            hasVisibleText: hasVisibleText,
            isDraftingProse: isDraftingProse,
            timingPhase: activity.timingPhase,
            isSettling: isSettling,
            isStopping: isStopping,
            awaitingApproval: awaiting,
            hasSandboxPrep: sandboxPrep != nil,
            hasSubagents: !activity.subagents.isEmpty,
            hasActiveScript: activity.activeScript != nil,
            hasPRGateLive: showLivePRGatePipeline,
            hasAlertNotices: !alertNotices.isEmpty,
            isQuietOrStuck: isQuietOrStuck,
            stepsExpandedByUser: false
        )
        let useCompactRibbon = canCompactToRibbon && !ribbonStepsExpanded
        let secondaryTimingLine: String? = {
            var parts: [String] = []
            if let total = activity.elapsedMs, let phase = activity.phaseElapsedMs, total - phase >= 1000 {
                parts.append("Total \(ChatTurnActivity.formatSpan(ms: total))")
            }
            if activity.thinkingDurationMs >= 1000 {
                let isSameAsLiveTimer = activity.timingPhase == .thinking
                    && activity.phaseElapsedMs.map { abs(activity.thinkingDurationMs - $0) < 1000 } == true
                if !isSameAsLiveTimer {
                    parts.append("Thought \(ChatTurnActivity.formatSpan(ms: activity.thinkingDurationMs))")
                }
            }
            if activity.toolCallCount > 0 {
                parts.append("\(activity.toolCallCount) \(activity.toolCallCount == 1 ? "tool" : "tools")")
            }
            return parts.isEmpty ? nil : parts.joined(separator: " · ")
        }()
        let activeThinkingDetail: String? = {
            if case .thinking(let detail) = activity.activePhase { return detail }
            return nil
        }()
        let shouldShowLiveThinking = showLiveThinking && (!activity.thinkingBlocks.isEmpty || activity.timingPhase == .thinking)
        // The pinned bar folds persisted events only; dedupe only once it can show the plan.
        let deduplicatePlanSteps = activity.planned && pinsPlanBar && {
            let pinned = ChatTurnActivity.fold(events: persistedEvents, since: since, now: now)
            return ChatTurnActivity.planProgress(steps: pinned.steps, planned: pinned.planned) != nil
        }()

        let resolvedAvatarSize = avatarSize ?? theme.chatAvatarSize

        HStack(alignment: .top, spacing: resolvedAvatarSize.gutterSpacing) {
            WorkPersonaAvatarView(
                id: speaker?.id,
                handle: nil,
                name: speakerName,
                size: resolvedAvatarSize.points,
                state: characterState,
                active: !isStopping,
                preferCharacter: true
            )

            VStack(alignment: .leading, spacing: 6) {
                // Message-row aligned persona identity header
                HStack(spacing: 8) {
                    Text(speakerName)
                        .font(.system(size: theme.pointSize(.body), weight: .semibold))
                        .foregroundStyle(p.text)
                        .lineLimit(1)

                    HStack(spacing: 4) {
                        ChatPulsingStatusDot(color: stageTint, size: 5, active: !isStopping)
                        Text(phaseBadge)
                            .font(.system(size: theme.pointSize(.micro), weight: .semibold))
                            .foregroundStyle(stageTint)
                    }
                    .padding(.horizontal, 7)
                    .padding(.vertical, 2)
                    .background(stageTint.opacity(0.12), in: Capsule())

                    if let liveTimerMs {
                        Text(ChatTurnActivity.formatSpan(ms: liveTimerMs))
                            .font(.system(size: theme.pointSize(.small), weight: .medium, design: .monospaced))
                            .monospacedDigit()
                            .foregroundStyle(p.secondaryText)
                    }

                    Spacer(minLength: 8)

                    if let secondaryTimingLine {
                        Text(secondaryTimingLine)
                            .font(.system(size: theme.pointSize(.micro), design: .monospaced))
                            .monospacedDigit()
                            .foregroundStyle(p.tertiaryText)
                            .lineLimit(1)
                    }
                }

                // 3B Text-First + Bottom Diorama: streamed text stays pinned at the top while
                // the animated diorama rides cleanly underneath (0 pt vertical drift on prose).
                VStack(alignment: .leading, spacing: 10) {
                    ChatLiveStreamCanvasView(
                        chatId: chatId,
                        runId: runId,
                        chatEnteredAt: chatEnteredAt,
                        confirmedOpening: activity.openingLine,
                        isSettling: isSettling,
                        timingPhase: activity.timingPhase,
                        railGutter: resolvedAvatarSize.gutterSpacing,
                        suppressInlineMaps: suppressInlineMaps,
                        onTextGrowth: onLiveTextGrowth
                    )

                    let cockpitCard = VStack(alignment: .leading, spacing: 0) {
                        // Main Diorama + Telemetry Split (width-driven so long wrapping text stays side-by-side)
                        ChatLiveStageSplitLayout {
                            ActivitySceneView(
                                kind: effectiveSceneKind,
                                stopping: isStopping || isSettling,
                                width: 136,
                                height: 76,
                                stageStyle: .diorama(tint: stageTint, ambientPulse: !isStopping && !isSettling, fillWidth: true)
                            )
                            Rectangle()
                                .fill(theme.swiftUIColor("border-subtle", fallback: p.border))
                            telemetryPane(
                                activity: activity,
                                stageTint: stageTint,
                                palette: p,
                                hasVisibleText: hasVisibleText,
                                canCollapseToRibbon: canCompactToRibbon && ribbonStepsExpanded
                            )
                        }

                        // Inline parallel subagent swimlanes
                        if !activity.subagents.isEmpty {
                            Divider()
                            ChatSubagentLanesView(lanes: activity.subagents, now: now, live: !isStopping)
                                .padding(.horizontal, 12)
                                .padding(.vertical, 9)
                        }

                        // Code Mode `run_script`: the calls inside a script never reach the harness's
                        // own tool stream, so the card shows them here as they run.
                        if let script = activity.activeScript {
                            Divider()
                            ChatScriptLiveSectionView(script: script, now: now, live: !isStopping)
                                .padding(.horizontal, 12)
                                .padding(.vertical, 9)
                        }

                        // Inline runner environment notices (conflict recovery, service failures, Docker unavailable)
                        if !alertNotices.isEmpty {
                            Divider()
                            ChatRunnerNoticeBannersView(notices: alertNotices)
                                .padding(.horizontal, 12)
                                .padding(.vertical, 8)
                        }

                        // Smart plan deduplication: when ChatPinnedPlanChecklistBar is already visible
                        // directly above the composer, omit the echoed plan row here and show only planless steps.
                        if !deduplicatePlanSteps && !displaySteps.isEmpty {
                            Divider()
                            VStack(alignment: .leading, spacing: 5) {
                                if !showAllSteps && folded.earlier > 0 {
                                    Button("Show \(folded.earlier) earlier step\(folded.earlier == 1 ? "" : "s")") {
                                        showAllSteps = true
                                    }
                                    .buttonStyle(.plain)
                                    .font(.system(size: theme.pointSize(.micro)))
                                    .foregroundStyle(p.accent)
                                }
                                ForEach(displaySteps, id: \.key) { step in
                                    ChatTurnStepRowView(step: step, live: !isStopping)
                                }
                            }
                            .padding(.horizontal, 12)
                            .padding(.vertical, 9)
                        }
                    }
                    .clipShape(RoundedRectangle(cornerRadius: 12))
                    .background {
                        // Shadow belongs on the static opaque backdrop shape outside clipShape, not on
                        // the container VStack: shadowing the VStack forces Core Animation to flatten and
                        // re-blur the animated diorama stage offscreen on every frame.
                        RoundedRectangle(cornerRadius: 12)
                            .fill(theme.swiftUIColor("surface-raised", fallback: p.surface))
                            .shadow(
                                color: (isStopping || isSettling ? Color.clear : stageTint.opacity(theme.mode == .dark ? 0.10 : 0.06)),
                                radius: 10,
                                y: 2
                            )
                    }
                    .overlay(
                        RoundedRectangle(cornerRadius: 12)
                            .stroke(
                                isStopping || isSettling
                                    ? p.border
                                    : stageTint.opacity(theme.mode == .dark ? 0.32 : 0.24),
                                lineWidth: 1
                            )
                    )

                    if let sandboxPrep {
                        ChatSandboxHandoffCardView(
                            prep: sandboxPrep,
                            onShowLogs: { context.showLogs() },
                            onRestartStack: { context.restartStack() }
                        )
                    } else {
                        let bottomStage = VStack(alignment: .leading, spacing: 0) {
                            if useCompactRibbon {
                                compactDraftingRibbon(
                                    activity: activity,
                                    sceneKind: effectiveSceneKind,
                                    stageTint: stageTint,
                                    palette: p
                                )
                                .transition(.opacity)
                            } else {
                                cockpitCard
                                    .transition(.opacity)
                            }
                        }
                        .animation(reduceMotion ? nil : .spring(response: 0.26, dampingFraction: 0.88), value: useCompactRibbon)

                        if let morphId, let morphNamespace {
                            bottomStage.matchedGeometryEffect(id: morphId, in: morphNamespace, isSource: true)
                        } else {
                            bottomStage
                        }
                    }

                    if let recalled = activity.recalledContext, !recalled.items.isEmpty {
                        ChatRecalledContextPillsView(chatId: chatId, recalled: recalled)
                    }

                    if shouldShowLiveThinking {
                        ChatLiveThinkingStreamView(
                            blocks: activity.thinkingBlocks,
                            activeDetail: activeThinkingDetail,
                            isActivelyThinking: activity.timingPhase == .thinking && !isStopping && !isSettling,
                            thinkingDurationMs: activity.thinkingDurationMs
                        )
                    }

                    // Unified step-by-step PR quality gates card during mid-turn `run_pr_gates`.
                    // Hands off in-place to `ChatPushRequestCardView` the moment `request_push`
                    // creates a push request, so only one gate pipeline card ever renders.
                    if showLivePRGatePipeline, let prGateLive = activity.prGateLive {
                        ChatPRGatesLivePipelineCardView(
                            state: prGateLive,
                            live: !isStopping,
                            now: now,
                            onInspectLogs: { context.showLogs() },
                            onCancelTurn: { cancelActiveTurn() },
                            onOpenDraftPR: { context.openExternal($0) }
                        )
                        .frame(maxWidth: 720, alignment: .leading)
                    }
                }
            }
            .frame(maxWidth: .infinity, alignment: .leading)
        }
        // The chat's persona companion acts out what this card shows, and idles once it's gone.
        .onChange(of: characterState, initial: true) { _, next in
            ChatCompanions.companion(for: chatId).work = next
        }
        .onDisappear { ChatCompanions.companion(for: chatId).work = nil }
        .onChange(of: since) { _, _ in
            showAllSteps = false
            ribbonStepsExpanded = false
            now = Date()
        }
        .onChange(of: activity.timingPhase) { _, nextPhase in
            if nextPhase == .tool {
                ribbonStepsExpanded = false
            }
        }
        .task(id: "\(runId ?? "")|\(since ?? "")") {
            watchRunEvents()
            await tickClockAndFallbackRefresh()
        }
        .onDisappear {
            if let watchedKey {
                context.store.stopObserving(watchedKey)
                self.watchedKey = nil
            }
        }
    }

    /// Sleek 38pt live mini-diorama ribbon shown beneath streaming prose while calmly drafting or
    /// settling (3B). Keeps the animated `ActivitySceneView` alive and lets the person expand the
    /// full cockpit/step list on demand without ever shifting text above.
    private func compactDraftingRibbon(
        activity: ChatTurnActivity,
        sceneKind: ActivitySceneKind,
        stageTint: Color,
        palette p: NativePalette
    ) -> some View {
        let label: String = {
            if isSettling {
                if activity.toolCallCount > 0 {
                    return "Finishing turn · \(activity.toolCallCount) \(activity.toolCallCount == 1 ? "tool" : "tools") done"
                }
                return "Finishing turn…"
            }
            if activity.toolCallCount > 0 {
                return "Drafting reply · \(activity.toolCallCount) \(activity.toolCallCount == 1 ? "tool" : "tools") done"
            }
            return "Drafting reply…"
        }()

        return HStack(spacing: 0) {
            ActivitySceneView(
                kind: sceneKind,
                stopping: isStopping || isSettling,
                width: 56,
                height: 36,
                stageStyle: .diorama(tint: stageTint, ambientPulse: !isStopping && !isSettling, fillWidth: false)
            )
            Rectangle()
                .fill(theme.swiftUIColor("border-subtle", fallback: p.border))
                .frame(width: 1)

            HStack(spacing: 8) {
                Text(label)
                    .font(.system(size: theme.pointSize(.small), weight: .medium))
                    .foregroundStyle(p.secondaryText)
                    .lineLimit(1)

                Spacer(minLength: 8)

                if !activity.steps.isEmpty {
                    Button {
                        withAnimation(reduceMotion ? nil : .easeInOut(duration: 0.18)) {
                            ribbonStepsExpanded = true
                        }
                    } label: {
                        HStack(spacing: 4) {
                            Text("\(activity.steps.count) \(activity.steps.count == 1 ? "step" : "steps")")
                            Image(systemName: "chevron.down")
                                .font(.system(size: 9, weight: .semibold))
                        }
                        .font(.system(size: theme.pointSize(.micro), weight: .medium))
                        .foregroundStyle(p.tertiaryText)
                    }
                    .buttonStyle(.plain)
                }
            }
            .padding(.horizontal, 12)
        }
        .frame(height: 38)
        .frame(maxWidth: .infinity, alignment: .leading)
        .clipShape(RoundedRectangle(cornerRadius: 12))
        .background {
            RoundedRectangle(cornerRadius: 12)
                .fill(theme.swiftUIColor("surface-raised", fallback: p.surface))
        }
        .overlay(
            RoundedRectangle(cornerRadius: 12)
                .stroke(
                    isSettling ? p.border : stageTint.opacity(theme.mode == .dark ? 0.26 : 0.20),
                    lineWidth: 1
                )
        )
    }

    private func telemetryPane(
        activity: ChatTurnActivity,
        stageTint: Color,
        palette p: NativePalette,
        hasVisibleText: Bool,
        canCollapseToRibbon: Bool
    ) -> some View {
        let headline: String = {
            if isStopping { return "Stopping turn…" }
            if isSettling { return "Finishing turn…" }
            let raw = activity.status.phrase
            guard !raw.isEmpty else { return "Working on it…" }
            return raw.prefix(1).uppercased() + raw.dropFirst() + "…"
        }()

        let positiveNotices = activity.runnerNotices.filter { $0.tone == .positive }
        let draftPRNum = (activity.prGateLive ?? activity.prGateStaging)?.draftPRNumber
        let draftPRUrl = (activity.prGateLive ?? activity.prGateStaging)?.draftPRURL
        let hasEnvChips = !positiveNotices.isEmpty || (draftPRNum != nil && (draftPRUrl?.isEmpty == false))

        return VStack(alignment: .leading, spacing: 6) {
            HStack(spacing: 8) {
                Text(headline)
                    .font(.system(size: theme.pointSize(.body), weight: .semibold))
                    .foregroundStyle(isStopping ? p.secondaryText : p.text)
                    .lineLimit(1)

                if canCollapseToRibbon {
                    Spacer(minLength: 6)
                    Button {
                        withAnimation(reduceMotion ? nil : .easeInOut(duration: 0.18)) {
                            ribbonStepsExpanded = false
                        }
                    } label: {
                        HStack(spacing: 3) {
                            Text("Compact")
                            Image(systemName: "chevron.up")
                                .font(.system(size: 8.5, weight: .semibold))
                        }
                        .font(.system(size: theme.pointSize(.micro), weight: .medium))
                        .foregroundStyle(p.tertiaryText)
                    }
                    .buttonStyle(.plain)
                }
            }

            if !isStopping, let target = activity.activeTarget, !target.isEmpty {
                ChatTargetTickerView(kind: activity.status.kind, target: target, tint: stageTint)
                    .animation(reduceMotion ? nil : .easeOut(duration: 0.22), value: target)
            }

            if !isStopping, hasEnvChips {
                ChatRunnerEnvChipsRow(
                    notices: positiveNotices,
                    draftPRNumber: draftPRNum,
                    draftPRURL: draftPRUrl,
                    onOpenDraftPR: { context.openExternal($0) }
                )
            }

            // Streamed text now renders directly in `ChatLiveStreamCanvasView` above the card;
            // keep tagged event narrations only when no streamed text is on screen yet (e.g. reconnect).
            if !hasVisibleText, let narration = activity.latestNarration, narration.tag != nil {
                ChatNarrationCalloutView(narration: narration, live: false)
            }

            // Two-tier heartbeat escalation for non-PR-gate long-running commands
            // (active PR gate cards render their own richer inline heartbeat & controls).
            if !isStopping, activity.prGateLive?.isRunning != true {
                if let liveness = activity.liveness, liveness.isQuiet {
                    HStack(spacing: 8) {
                        ChatLivenessHeartbeatBadgeView(liveness: liveness, animate: false)
                        if liveness.isStuck {
                            Button("Inspect logs") {
                                context.showLogs()
                            }
                            .buttonStyle(.plain)
                            .font(.system(size: theme.pointSize(.micro), weight: .semibold))
                            .foregroundStyle(p.text)
                            .padding(.horizontal, 7)
                            .padding(.vertical, 2.5)
                            .background(theme.swiftUIColor("surface-sunken", fallback: p.surface), in: RoundedRectangle(cornerRadius: 5))
                            .overlay(RoundedRectangle(cornerRadius: 5).stroke(p.border))

                            Button(cancellingTurn ? "Cancelling…" : "Cancel") {
                                cancelActiveTurn()
                            }
                            .buttonStyle(.plain)
                            .disabled(cancellingTurn)
                            .font(.system(size: theme.pointSize(.micro), weight: .semibold))
                            .foregroundStyle(theme.swiftUIColor("pill-blocked-fg", fallback: .red))
                            .padding(.horizontal, 7)
                            .padding(.vertical, 2.5)
                            .background(theme.swiftUIColor("pill-blocked-fg", fallback: .red).opacity(0.14), in: RoundedRectangle(cornerRadius: 5))
                            .overlay(RoundedRectangle(cornerRadius: 5).stroke(theme.swiftUIColor("pill-blocked-fg", fallback: .red).opacity(0.38)))
                        }
                    }
                } else if activity.quiet {
                    HStack(spacing: 5) {
                        Image(systemName: "hourglass")
                            .font(.system(size: 10, weight: .semibold))
                        Text("Still working — no new events for a bit.")
                            .font(.system(size: theme.pointSize(.micro), weight: .medium))
                    }
                    .foregroundStyle(theme.swiftUIColor("state-human", fallback: .orange))
                }
            }
        }
        .padding(.horizontal, 14)
        .padding(.vertical, 11)
        .frame(maxWidth: .infinity, alignment: .leading)
    }

    private func cancelActiveTurn() {
        guard !cancellingTurn else { return }
        cancellingTurn = true
        Task {
            defer { cancellingTurn = false }
            do {
                _ = try await context.store.mutate(
                    API.cancelChatTurn(id: chatId),
                    invalidating: QueryInvalidation(resources: ["chats"])
                )
            } catch {
                vlog("chat: cancelChatTurn(\(chatId)) failed: \(error)")
                let msg = (error as? APIError)?.userMessage ?? error.localizedDescription
                context.showToast(ToastItemModel(id: "chat.cancel.err.\(chatId)", title: "Couldn\u{2019}t stop turn", description: msg, tone: .error))
            }
        }
    }

    private func resolvedStageTint(
        activity: ChatTurnActivity,
        awaiting: Bool,
        palette p: NativePalette
    ) -> Color {
        if isStopping { return p.tertiaryText }
        if isSettling { return theme.swiftUIColor("state-done", fallback: p.accent) }
        if activity.liveness?.isStuck == true {
            return theme.swiftUIColor("pill-blocked-fg", fallback: .red)
        }
        if awaiting || activity.quiet || activity.liveness?.isQuiet == true {
            return theme.swiftUIColor("state-human", fallback: theme.swiftUIColor("state-progress", fallback: .orange))
        }
        switch activity.status.kind {
        case .tests, .build:
            return theme.swiftUIColor("state-done", fallback: p.accent)
        default:
            break
        }
        if let speakerId = speaker?.id,
           let matched = personas.first(where: { $0.id == speakerId }),
           let hex = Color(cssHex: matched.color) {
            return hex
        }
        return p.accent
    }

    private func resolvedPhaseBadge(activity: ChatTurnActivity, awaiting: Bool, isDraftingProse: Bool) -> String {
        if isStopping { return "Stopping" }
        if isSettling { return "Finishing" }
        if awaiting { return "Needs you" }
        if isDraftingProse && activity.timingPhase != .tool { return "Drafting" }
        switch activity.timingPhase {
        case .thinking: return "Thinking"
        case .tool: return "Working"
        case .writingReply: return "Drafting"
        }
    }

    private func watchRunEvents() {
        if let watchedKey {
            context.store.stopObserving(watchedKey)
            self.watchedKey = nil
        }
        guard let req = runEventsRequest else { return }
        context.store.observe(req)
        context.store.load(req)
        watchedKey = req.key
    }

    /// Ticks the local 1s timer smoothly while relying on SSE `run.events` invalidation for live data;
    /// only triggers a safety refetch if no SSE-driven update landed in the last 8 seconds.
    private func tickClockAndFallbackRefresh() async {
        while !Task.isCancelled {
            try? await Task.sleep(for: .seconds(1))
            guard !Task.isCancelled else { return }
            let current = Date()
            now = current
            if let req = runEventsRequest {
                let updatedAt = context.store.entry(req).updatedAt
                let isStale = updatedAt.map { current.timeIntervalSince($0) >= Self.sseFallbackStaleSeconds } ?? true
                if isStale {
                    _ = await context.store.refetch(req)
                }
            }
        }
    }
}

// MARK: - Runner Environment Chips & Inline Notices

/// Compact positive environment chips inside the live cockpit telemetry pane
/// (e.g. `Postgres ready`, clickable `Draft PR #820 backed up`).
private struct ChatRunnerEnvChipsRow: View {
    @Environment(\.vesperTheme) private var theme

    let notices: [ChatRunnerNotice]
    let draftPRNumber: Int?
    let draftPRURL: String?
    let onOpenDraftPR: (String) -> Void

    var body: some View {
        let p = theme.palette
        let done = theme.swiftUIColor("state-done", fallback: .green)

        ScrollView(.horizontal, showsIndicators: false) {
            HStack(spacing: 5) {
                ForEach(notices) { notice in
                    HStack(spacing: 4) {
                        Circle()
                            .fill(done)
                            .frame(width: 5, height: 5)
                        Text(notice.title)
                            .font(.system(size: theme.pointSize(.micro), weight: .medium))
                            .foregroundStyle(p.secondaryText)
                            .lineLimit(1)
                    }
                    .padding(.horizontal, 6.5)
                    .padding(.vertical, 2)
                    .background(done.opacity(theme.mode == .dark ? 0.12 : 0.08), in: Capsule())
                    .overlay(Capsule().stroke(done.opacity(0.24), lineWidth: 0.75))
                    .help(notice.detail ?? notice.title)
                }

                if let num = draftPRNumber, num > 0, let url = draftPRURL, !url.isEmpty {
                    Button {
                        onOpenDraftPR(url)
                    } label: {
                        HStack(spacing: 4) {
                            Image(systemName: "checkmark.shield")
                                .font(.system(size: 9, weight: .semibold))
                                .foregroundStyle(p.accent)
                            Text("Draft PR #\(num) backed up")
                                .font(.system(size: theme.pointSize(.micro), weight: .medium))
                                .foregroundStyle(p.accent)
                                .lineLimit(1)
                        }
                        .padding(.horizontal, 6.5)
                        .padding(.vertical, 2)
                        .background(p.accent.opacity(theme.mode == .dark ? 0.14 : 0.09), in: Capsule())
                        .overlay(Capsule().stroke(p.accent.opacity(0.28), lineWidth: 0.75))
                    }
                    .buttonStyle(.plain)
                    .help("Open draft backup PR #\(num)")
                }
            }
        }
    }
}

/// Inline warning/failure banners surfaced inside the cockpit card when the runner
/// recovers from a stale Docker container conflict or fails to start test services.
private struct ChatRunnerNoticeBannersView: View {
    @Environment(\.vesperTheme) private var theme

    let notices: [ChatRunnerNotice]

    var body: some View {
        let p = theme.palette
        let warn = theme.swiftUIColor("state-human", fallback: .orange)
        let danger = theme.swiftUIColor("pill-blocked-fg", fallback: .red)

        VStack(alignment: .leading, spacing: 6) {
            ForEach(notices) { notice in
                let toneColor = notice.tone == .danger ? danger : warn
                let icon = notice.tone == .danger ? "xmark.octagon.fill" : "exclamationmark.triangle.fill"
                HStack(alignment: .top, spacing: 7) {
                    Image(systemName: icon)
                        .font(.system(size: 11, weight: .semibold))
                        .foregroundStyle(toneColor)
                        .padding(.top, 1)

                    VStack(alignment: .leading, spacing: 2) {
                        Text(notice.title)
                            .font(.system(size: theme.pointSize(.small), weight: .semibold))
                            .foregroundStyle(p.text)
                        if let detail = notice.detail, !detail.isEmpty {
                            Text(detail)
                                .font(.system(size: theme.pointSize(.micro)))
                                .foregroundStyle(p.secondaryText)
                                .fixedSize(horizontal: false, vertical: true)
                        }
                    }
                    Spacer(minLength: 4)
                }
                .padding(.horizontal, 9)
                .padding(.vertical, 7)
                .frame(maxWidth: .infinity, alignment: .leading)
                .background(toneColor.opacity(theme.mode == .dark ? 0.11 : 0.07), in: RoundedRectangle(cornerRadius: 7))
                .overlay(RoundedRectangle(cornerRadius: 7).stroke(toneColor.opacity(0.32), lineWidth: 1))
            }
        }
    }
}
