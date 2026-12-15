import SwiftUI
import VesperCore

// MARK: - Work log
//
// One container for everything a turn did that isn't its answer: reasoning, the notes a persona
// says between tool calls, and tool steps, in the order they happened, each with its own glyph.
// It is open while the turn works and folds to a single line ("Worked for 18s · 3 thoughts ·
// 2 notes · 2 steps") once the reply starts, so the reply is the only thing left standing in
// the transcript. `ChatWorkLogLogic` builds the rows; this file draws them, live
// (`ChatLiveActivityCardView`) and once stored (`ChatTurnStepsCardView`).
//
// When the turn said anything between tool calls, the rows group into chapters: each note heads
// the thoughts and steps that followed it. Only the newest chapter of a running turn is open;
// the rest shrink to one line with their step count and time, so a long turn stays a short list.

enum ChatWorkLogPhase {
    /// The turn is still working.
    case working(elapsedMs: Int?)
    case finished(outcome: ChatTurnOutcome, durationMs: Int?)
}

struct ChatWorkLogView: View {
    @Environment(\.vesperTheme) private var theme
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    let entries: [ChatWorkLogEntry]
    let phase: ChatWorkLogPhase
    /// Whether the log starts open. Once the person toggles it, their choice wins.
    let defaultExpanded: Bool
    /// Animates the running step; false for a stopping turn and for stored logs.
    var live = false
    /// Reasoning is streaming right now: a quiet tail row shows its latest heading.
    var isThinking = false
    var thinkingDetail: String?
    /// Steps folded out of the log, and how to bring them back.
    var earlierSteps = 0
    var onShowEarlier: (() -> Void)?
    /// A `run_script` step's calls, shown under the step.
    var script: (ChatTurnStep) -> ChatScriptRun? = { _ in nil }
    var subagents: [ChatSubagentLane] = []
    var subagentsNow: Date?
    /// Stored notes' rows in the transcript's find list, by note id.
    var noteFindRows: [String: Int] = [:]
    /// Extras at the trailing edge of the header (e.g. Roll back).
    var accessory: AnyView?
    var recallChatId: String?
    var recalled: ChatRecalledContext?
    var maxBodyHeight: CGFloat = 360

    @State private var userExpanded: Bool?
    /// Chapters the person opened or closed, by id; the rest follow `chapterOpensByDefault`.
    @State private var chapterOverrides: [String: Bool] = [:]

    private var isExpanded: Bool { userExpanded ?? defaultExpanded }

    var body: some View {
        let p = theme.palette
        let working = isWorking
        let compact = !isExpanded && !working
        VStack(alignment: .leading, spacing: 0) {
            Button {
                withAnimation(reduceMotion ? nil : .easeInOut(duration: 0.15)) {
                    userExpanded = !isExpanded
                }
            } label: {
                if compact {
                    HStack(spacing: 9) {
                        leadingIcon(palette: p)
                        Text(title).fixedSize()
                        if let count = recalled?.items.count, count > 0 {
                            Text("· \(count) local \(count == 1 ? "source" : "sources")")
                                .foregroundStyle(p.tertiaryText)
                                .lineLimit(1)
                        }
                        Image(systemName: "chevron.right").imageScale(.small)
                        if let accessory { accessory }
                    }
                    .font(.system(size: theme.pointSize(.small), weight: .medium))
                    .foregroundStyle(p.secondaryText)
                    .padding(.vertical, 5)
                    .contentShape(Rectangle())
                } else {
                    header(palette: p)
                }
            }
            .buttonStyle(.plain)
            .accessibilityLabel(accessibilityTitle)
            .accessibilityHint(isExpanded ? "Hides the work log" : "Shows the work log")

            if isExpanded {
                Divider()
                if let recallChatId, let recalled, !recalled.items.isEmpty {
                    ChatRecalledContextPillsView(chatId: recallChatId, recalled: recalled, initiallyExpanded: true)
                        .padding(8)
                }
                if !entries.isEmpty { logBody(palette: p) }
            }
        }
        .background(compact ? Color.clear : theme.swiftUIColor("surface-sunken", fallback: p.surface), in: RoundedRectangle(cornerRadius: 12))
        .overlay(
            RoundedRectangle(cornerRadius: 12)
                .stroke(compact ? Color.clear : borderColor(palette: p, working: working))
        )
    }

    // MARK: Header

    private var isWorking: Bool {
        if case .working = phase { return true }
        return false
    }

    private var title: String {
        switch phase {
        case .working:
            return "Working"
        case .finished(let outcome, let durationMs):
            let verb = switch outcome {
            case .done: "Finished"
            case .failed: "Failed"
            case .stopped: "Stopped"
            }
            guard let ms = durationMs, ms >= 1000 else { return verb }
            let preposition = outcome == .done ? "in" : "after"
            return "\(verb) \(preposition) \(ChatTurnActivity.formatSpan(ms: ms))"
        }
    }

    private var accessibilityTitle: String {
        let summary = taWorkLogSummary(counts: taWorkLogCounts(entries: entries))
        let base = summary.isEmpty ? title : "\(title), \(summary)"
        guard let count = recalled?.items.count, count > 0 else { return base }
        return "\(base), \(count) local sources"
    }

    private func borderColor(palette p: NativePalette, working: Bool) -> Color {
        switch phase {
        case .working:
            return live ? p.accent.opacity(0.3) : p.border
        case .finished(let outcome, _):
            return outcome == .failed
                ? theme.swiftUIColor("pill-blocked-fg", fallback: .red).opacity(0.4)
                : p.border
        }
    }

    private func header(palette p: NativePalette) -> some View {
        HStack(spacing: 8) {
            leadingIcon(palette: p)
            Text(title)
                .font(.system(size: theme.pointSize(.small), weight: .semibold))
                .foregroundStyle(p.text)
                .lineLimit(1)
            if case .working(let elapsedMs) = phase, let elapsedMs, elapsedMs >= 1000 {
                Text(ChatTurnActivity.formatSpan(ms: elapsedMs))
                    .font(.system(size: theme.pointSize(.micro), design: .monospaced))
                    .monospacedDigit()
                    .foregroundStyle(p.tertiaryText)
            }
            if !isExpanded, let subtitle = collapsedSubtitle {
                Text(subtitle)
                    .font(.system(size: theme.pointSize(.small)))
                    .foregroundStyle(p.tertiaryText)
                    .lineLimit(1)
                    .truncationMode(.tail)
            }
            Spacer(minLength: 8)
            if let accessory { accessory }
            Image(systemName: isExpanded ? "chevron.up" : "chevron.down")
                .font(.system(size: 9, weight: .semibold))
                .foregroundStyle(p.tertiaryText)
        }
        .padding(.horizontal, 12)
        .padding(.vertical, 8)
        .contentShape(Rectangle())
    }

    @ViewBuilder
    private func leadingIcon(palette p: NativePalette) -> some View {
        switch phase {
        case .working:
            if live {
                ChatPulsingStatusDot(color: p.accent, size: 6, active: true)
            } else {
                Image(systemName: "circle.dotted")
                    .imageScale(.small)
                    .foregroundStyle(p.tertiaryText)
            }
        case .finished(let outcome, _):
            Image(systemName: outcome == .done ? "checkmark.circle.fill" : (outcome == .failed ? "xmark.circle.fill" : "pause.circle.fill"))
                .imageScale(.small)
                .foregroundStyle(outcomeColor(outcome, palette: p))
        }
    }

    private func outcomeColor(_ outcome: ChatTurnOutcome, palette p: NativePalette) -> Color {
        switch outcome {
        case .done: theme.swiftUIColor("state-done", fallback: .green)
        case .failed: theme.swiftUIColor("pill-blocked-fg", fallback: .red)
        case .stopped: p.tertiaryText
        }
    }

    /// What the folded header says after its title: the newest row while working, the counts once done.
    private var collapsedSubtitle: String? {
        switch phase {
        case .working:
            if let last = entries.last {
                return Self.label(for: last)
            }
            return isThinking ? (thinkingDetail ?? "Thinking…") : "Starting…"
        case .finished:
            let summary = taWorkLogSummary(counts: taWorkLogCounts(entries: entries))
            return summary.isEmpty ? nil : summary
        }
    }

    static func label(for entry: ChatWorkLogEntry) -> String {
        switch entry {
        case .thought(let block):
            block.heading ?? "Thinking…"
        case .note(let note):
            firstLine(of: note.text)
        case .step(let step, _):
            step.title
        }
    }

    // MARK: Body

    private func logBody(palette p: NativePalette) -> some View {
        ScrollViewReader { proxy in
            ScrollView {
                VStack(alignment: .leading, spacing: 0) {
                    if earlierSteps > 0, let onShowEarlier {
                        Button("Show \(earlierSteps) earlier step\(earlierSteps == 1 ? "" : "s")", action: onShowEarlier)
                            .buttonStyle(.plain)
                            .font(.system(size: theme.pointSize(.micro)))
                            .foregroundStyle(p.accent)
                            .padding(.bottom, 8)
                    }
                    let showsTail = isThinking && live
                    let grouped = taWorkLogChapters(entries: entries)
                    if grouped.chapters.isEmpty {
                        ForEach(Array(entries.enumerated()), id: \.element.id) { index, entry in
                            let isLast = index == entries.count - 1 && !showsTail && subagents.isEmpty
                            row(entry, isLast: isLast, palette: p)
                                .id(entry.id)
                        }
                    } else {
                        chapterRows(grouped, showsTail: showsTail, palette: p)
                    }
                    if showsTail {
                        thinkingTail(isLast: subagents.isEmpty, palette: p)
                            .id("work-log-tail")
                    }
                    if !subagents.isEmpty {
                        Divider().padding(.vertical, 6)
                        ChatSubagentLanesView(lanes: subagents, now: subagentsNow, live: live)
                    }
                }
                .padding(.horizontal, 12)
                .padding(.vertical, 10)
            }
            .frame(maxHeight: maxBodyHeight)
            .modifier(ChatWorkLogTopFade(enabled: live))
            .onChange(of: entries.last?.id) { _, id in
                guard live, let id else { return }
                withAnimation(reduceMotion ? nil : .easeOut(duration: 0.2)) {
                    proxy.scrollTo(isThinking ? "work-log-tail" : id, anchor: .bottom)
                }
            }
        }
    }

    @ViewBuilder
    private func row(_ entry: ChatWorkLogEntry, isLast: Bool, palette p: NativePalette) -> some View {
        switch entry {
        case .thought(let block):
            ChatWorkLogRow(glyph: "sparkle", tint: p.tertiaryText, isLast: isLast) {
                ChatLightweightMarkdownView(text: block.text)
            }
        case .note(let note):
            let tint = note.tag.map { ChatWorkNoteTagPill.color(for: $0, theme: theme) } ?? p.accent
            ChatWorkLogRow(glyph: "text.bubble", tint: tint, isLast: isLast) {
                HStack(alignment: .top, spacing: 6) {
                    if let tag = note.tag {
                        ChatWorkNoteTagPill(tag: tag)
                            .padding(.top, 2)
                    }
                    MarkdownView(
                        markdown: note.text,
                        textStyle: .chat,
                        textColor: "text-secondary",
                        chat: true,
                        findRow: noteFindRows[note.id]
                    )
                }
                .frame(maxWidth: .infinity, alignment: .leading)
            }
        case .step(let step, let showsIntent):
            ChatWorkLogRow(glyph: "terminal", tint: p.tertiaryText, isLast: isLast) {
                VStack(alignment: .leading, spacing: 3) {
                    ChatTurnStepRowView(step: step, live: live, leadingStatus: false, showsIntent: showsIntent)
                    if let script = script(step) {
                        ChatScriptStepDetailView(script: script)
                    }
                }
            }
        }
    }

    // MARK: Chapters

    @ViewBuilder
    private func chapterRows(_ grouped: ChatWorkLogChapters, showsTail: Bool, palette p: NativePalette) -> some View {
        let chapters = grouped.chapters
        let headed = chapters.filter { $0.note != nil }.count
        let trailsAfter = showsTail || !subagents.isEmpty || !grouped.planned.isEmpty
        ForEach(Array(chapters.enumerated()), id: \.element.id) { index, chapter in
            let isLastChapter = index == chapters.count - 1
            let isLast = isLastChapter && !trailsAfter
            if let note = chapter.note {
                let open = chapterOverrides[chapter.id]
                    ?? chapterOpensByDefault(isNewest: isLastChapter, headedCount: headed)
                chapterRow(chapter, note: note, open: open, isNewest: isLastChapter && live, isLast: isLast, palette: p)
                    // The note's own row id, so following the newest row still scrolls to it.
                    .id("note-\(note.id)")
            } else {
                // What the turn did before its first note sits on the rail ungrouped.
                ForEach(Array(chapter.entries.enumerated()), id: \.element.id) { rowIndex, entry in
                    row(entry, isLast: isLast && rowIndex == chapter.entries.count - 1, palette: p)
                        .id(entry.id)
                }
            }
        }
        ForEach(Array(grouped.planned.enumerated()), id: \.element.id) { index, entry in
            row(entry, isLast: index == grouped.planned.count - 1 && !showsTail && subagents.isEmpty, palette: p)
                .id(entry.id)
        }
    }

    /// A running turn opens only its newest chapter; a turn with a single note opens it too,
    /// since folding the only chapter would hide the whole log behind one line.
    private func chapterOpensByDefault(isNewest: Bool, headedCount: Int) -> Bool {
        (live && isNewest) || headedCount == 1
    }

    private func toggleChapter(_ id: String, isOpen: Bool) {
        withAnimation(reduceMotion ? nil : .easeInOut(duration: 0.15)) {
            chapterOverrides[id] = !isOpen
        }
    }

    private func chapterRow(
        _ chapter: ChatWorkLogChapter,
        note: ChatWorkLogNote,
        open: Bool,
        isNewest: Bool,
        isLast: Bool,
        palette p: NativePalette
    ) -> some View {
        ChatWorkLogRow(glyph: "text.bubble", tint: chapterTint(chapter, note: note, palette: p), isLast: isLast) {
            VStack(alignment: .leading, spacing: 0) {
                if open {
                    HStack(alignment: .top, spacing: 6) {
                        if let tag = note.tag {
                            ChatWorkNoteTagPill(tag: tag)
                                .padding(.top, 2)
                        }
                        MarkdownView(
                            markdown: note.text,
                            textStyle: .chat,
                            textColor: isNewest ? "text" : "text-secondary",
                            chat: true,
                            findRow: noteFindRows[note.id]
                        )
                        .frame(maxWidth: .infinity, alignment: .leading)
                        chapterToggle(chapter, open: true, palette: p)
                    }
                    if !chapter.entries.isEmpty {
                        VStack(alignment: .leading, spacing: 0) {
                            ForEach(Array(chapter.entries.enumerated()), id: \.element.id) { index, entry in
                                row(entry, isLast: index == chapter.entries.count - 1, palette: p)
                                    .id(entry.id)
                            }
                        }
                        .padding(.top, 8)
                    }
                } else {
                    Button {
                        toggleChapter(chapter.id, isOpen: false)
                    } label: {
                        HStack(spacing: 8) {
                            if let tag = note.tag {
                                ChatWorkNoteTagPill(tag: tag)
                            }
                            Text(ChatLightweightMarkdownView.inlineAttributed(Self.firstLine(of: note.text), theme: theme))
                                .font(.system(size: theme.pointSize(.small)))
                                .foregroundStyle(p.secondaryText)
                                .lineLimit(1)
                                .truncationMode(.tail)
                                .frame(maxWidth: .infinity, alignment: .leading)
                            if let meta = Self.chapterMeta(chapter) {
                                Text(meta)
                                    .font(.system(size: theme.pointSize(.micro), design: .monospaced))
                                    .monospacedDigit()
                                    .foregroundStyle(p.tertiaryText)
                                    .lineLimit(1)
                                    .fixedSize()
                            }
                            chapterStatus(chapter, palette: p)
                            Image(systemName: "chevron.down")
                                .font(.system(size: 8, weight: .semibold))
                                .foregroundStyle(p.tertiaryText)
                        }
                        .contentShape(Rectangle())
                    }
                    .buttonStyle(.plain)
                    .accessibilityLabel([Self.firstLine(of: note.text), Self.chapterMeta(chapter)].compactMap { $0 }.joined(separator: ", "))
                    .accessibilityHint("Shows this part of the work log")
                }
            }
        }
    }

    private func chapterToggle(_ chapter: ChatWorkLogChapter, open: Bool, palette p: NativePalette) -> some View {
        Button {
            toggleChapter(chapter.id, isOpen: open)
        } label: {
            Image(systemName: open ? "chevron.up" : "chevron.down")
                .font(.system(size: 8, weight: .semibold))
                .foregroundStyle(p.tertiaryText)
                .frame(width: 16, height: 16)
                .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .padding(.top, 2)
        .accessibilityLabel(open ? "Hide this part" : "Show this part")
    }

    @ViewBuilder
    private func chapterStatus(_ chapter: ChatWorkLogChapter, palette p: NativePalette) -> some View {
        switch chapter.state {
        case .failed:
            Image(systemName: "xmark.circle.fill")
                .imageScale(.small)
                .foregroundStyle(theme.swiftUIColor("pill-blocked-fg", fallback: .red))
        case .active, .planned:
            if live {
                ChatPulsingStatusDot(color: p.accent, size: 5, active: true)
            }
        case .done:
            if chapter.stepCount > 0 {
                Image(systemName: "checkmark.circle.fill")
                    .imageScale(.small)
                    .foregroundStyle(theme.swiftUIColor("state-done", fallback: .green))
            }
        }
    }

    private func chapterTint(_ chapter: ChatWorkLogChapter, note: ChatWorkLogNote, palette p: NativePalette) -> Color {
        if chapter.state == .failed { return theme.swiftUIColor("pill-blocked-fg", fallback: .red) }
        return note.tag.map { ChatWorkNoteTagPill.color(for: $0, theme: theme) } ?? p.accent
    }

    static func firstLine(of text: String) -> String {
        text.split(whereSeparator: \.isNewline).first.map(String.init) ?? text
    }

    /// "3 steps · 52s"; nil for a chapter that only thought.
    static func chapterMeta(_ chapter: ChatWorkLogChapter) -> String? {
        guard chapter.stepCount > 0 else { return nil }
        var parts = ["\(chapter.stepCount) step\(chapter.stepCount == 1 ? "" : "s")"]
        if let ms = chapter.durationMs, ms >= 1000 {
            parts.append(ChatTurnActivity.formatSpan(ms: Int(ms)))
        }
        return parts.joined(separator: " · ")
    }

    private func thinkingTail(isLast: Bool, palette p: NativePalette) -> some View {
        ChatWorkLogRow(glyph: "sparkle", tint: p.accent, isLast: isLast) {
            Text(thinkingDetail?.isEmpty == false ? thinkingDetail! : "Reasoning…")
                .font(.system(size: theme.pointSize(.small)))
                .italic()
                .foregroundStyle(p.tertiaryText)
                .lineLimit(2)
        }
    }
}

/// One timeline row: a glyph on the rail, joined to the next row by a hairline.
private struct ChatWorkLogRow<Content: View>: View {
    @Environment(\.vesperTheme) private var theme

    let glyph: String
    let tint: Color
    let isLast: Bool
    @ViewBuilder var content: Content

    private static var glyphSize: CGFloat { 18 }

    var body: some View {
        let p = theme.palette
        HStack(alignment: .top, spacing: 8) {
            Image(systemName: glyph)
                .font(.system(size: 8.5, weight: .semibold))
                .foregroundStyle(tint)
                .frame(width: Self.glyphSize, height: Self.glyphSize)
                .background(p.surface, in: Circle())
                .overlay(Circle().stroke(tint.opacity(0.35), lineWidth: 1))
                .accessibilityHidden(true)
            content
                .frame(maxWidth: .infinity, alignment: .leading)
                .padding(.top, 1)
        }
        .padding(.bottom, isLast ? 0 : 9)
        .background(alignment: .topLeading) {
            if !isLast {
                Rectangle()
                    .fill(p.border)
                    .frame(width: 1)
                    .padding(.top, Self.glyphSize + 1)
                    .offset(x: Self.glyphSize / 2 - 0.5)
            }
        }
    }
}

/// Soft top-edge fade for a log that scrolls while it streams.
private struct ChatWorkLogTopFade: ViewModifier {
    let enabled: Bool

    func body(content: Content) -> some View {
        if enabled {
            content.mask {
                VStack(spacing: 0) {
                    LinearGradient(colors: [.clear, .black], startPoint: .top, endPoint: .bottom)
                        .frame(height: 14)
                    Color.black
                }
            }
        } else {
            content
        }
    }
}
