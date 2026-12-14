import SwiftUI
import VesperCore

// MARK: - Activity Scene Icon Mapping

/// Small glyphs for places too tight for the animated scene (the live card's target ticker,
/// compact rows); anywhere with room shows `ActivitySceneView` instead.
extension ActivitySceneKind {
    var sfSymbol: String {
        switch self {
        case .thinking: "brain.head.profile"
        case .nextStep: "arrow.triangle.turn.up.right.diamond"
        case .writingReply: "pencil.line"
        case .connector: "cable.connector"
        case .secret: "key.fill"
        case .wiki: "book.pages"
        case .tickets, .ticketLookup: "checklist"
        case .readingCode: "doc.text.magnifyingglass"
        case .searchingCode: "magnifyingglass"
        case .writingCode: "chevron.left.forwardslash.chevron.right"
        case .tests: "checkmark.seal"
        case .build: "hammer"
        case .install: "shippingbox"
        case .terminal: "terminal"
        case .github: "network"
        case .commit: "arrow.triangle.branch"
        case .push: "arrow.up.circle"
        case .pullRequest: "arrow.triangle.pull"
        case .repoHistory: "clock.arrow.circlepath"
        case .web, .webPage: "globe"
        case .video: "film"
        case .image, .imageView: "photo"
        case .canvas, .canvasComment: "rectangle.and.pencil.and.ellipsis"
        case .design, .designView: "paintbrush"
        case .playground: "play.rectangle"
        case .runs: "bolt.circle"
        case .workflow: "flowchart"
        case .memory, .memorySave: "memorychip"
        case .chatHistory: "bubble.left.and.bubble.right"
        case .repoSearch, .repoAttach: "folder.badge.gearshape"
        case .videoRender: "film.stack"
        case .audioRender: "waveform"
        case .finance, .financeSort: "chart.line.uptrend.xyaxis"
        case .persona: "person.crop.circle"
        case .schedule: "calendar.badge.clock"
        case .learning: "graduationcap"
        case .research: "doc.text.magnifyingglass"
        case .space: "square.stack.3d.up"
        case .savedLinks: "bookmark"
        case .projects: "folder"
        case .library: "photo.on.rectangle"
        case .inbox: "tray"
        case .chart: "chart.bar"
        case .diagram: "point.3.connected.trianglepath.dotted"
        case .app, .customApp: "app.badge"
        case .database: "cylinder.split.1x2"
        case .http: "network"
        case .pdf: "doc.richtext"
        case .subagent: "person.2.wave.2"
        case .choices: "list.bullet.circle"
        case .script: "curlybraces"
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
        }
    }

    var tintColor: Color {
        switch self {
        case .thinking, .nextStep: .purple
        case .writingReply: .blue
        case .readingCode, .searchingCode, .writingCode: .indigo
        case .tests: .green
        case .build, .install, .terminal: .orange
        case .commit, .push, .pullRequest, .github, .repoHistory: .teal
        case .web, .webPage: .cyan
        case .wiki, .memory, .memorySave: .mint
        case .image, .imageView, .video, .design, .designView: .pink
        default: .accentColor
        }
    }
}

// MARK: - Live Working / Thinking Card (Matches Desktop ChatLiveActivityCardView)

/// The running turn, laid out like the desktop's 3B text-first live cockpit: the speaker's
/// animated character with a phase pill and live timer, then streamed prose pinned at the top,
/// then the animated diorama card below (compacting to a 38pt ribbon while calmly drafting or
/// settling so prose above never shifts vertically), then the thinking disclosure.
struct ChatLiveActivityCardView<StreamedContent: View>: View {
    let speakerName: String
    let events: [API.RunEvent]
    let since: String?
    let awaitingApproval: Bool
    let onStop: (() -> Void)?
    /// The chat's persona and harness pick the header character; without either it shows an initial.
    var persona: API.PersonaSummary? = nil
    var harness: API.Harness? = nil
    /// Fetches the persona's character SVG, which chat sessions don't carry.
    var client: APIClient? = nil
    /// The stop request is in flight: the scene winds down and the character goes still.
    var isStopping: Bool = false
    /// True during the brief atomic handoff window after `session.state` flips idle while
    /// `listChatMessages` is still delivering the persisted reply row.
    var isSettling: Bool = false
    /// Segment-boundary stream hints from `ChatStreamingTurn` so every harness can compact
    /// the bottom diorama smoothly while drafting prose.
    var isDraftingProse: Bool = false
    var hasVisibleText: Bool = false
    /// Renders `activity.openingLine` inline when callers do not supply a unified `streamedContent` canvas.
    var showOpeningLine: Bool = true
    @ViewBuilder var streamedContent: () -> StreamedContent

    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @State private var now = Date()
    @State private var showAllSteps = false
    @State private var ribbonStepsExpanded = false
    @State private var showThinking = false

    private let timer = Timer.publish(every: 1, on: .main, in: .common).autoconnect()

    var body: some View {
        let activity = ChatTurnActivity.fold(
            events: events.map(ChatRunEvent.init),
            since: since,
            now: now
        )
        let folded = ChatTurnActivity.foldSteps(activity.steps)
        let displaySteps = showAllSteps ? activity.steps : folded.shown
        let planProgress = ChatTurnActivity.planProgress(steps: activity.steps, planned: activity.planned)
        let liveTimerMs = activity.phaseElapsedMs ?? activity.elapsedMs
        let effectiveHasVisibleText = hasVisibleText
            || (activity.openingLine?.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty == false)
        let effectiveSceneKind: ActivitySceneKind = (isDraftingProse || isSettling) && activity.timingPhase != .tool && activity.status.sceneKind == .thinking
            ? .writingReply
            : activity.status.sceneKind
        let characterState = CharacterState.forActivity(effectiveSceneKind, awaiting: awaitingApproval, stopping: isStopping)
        let stageTint = stageTint(activity: activity)
        let activeThinkingDetail: String? = {
            if case .thinking(let detail) = activity.activePhase { return detail }
            return nil
        }()
        let canCompactToRibbon = ChatLiveCaptionLogic.shouldCompactBottomDiorama(
            hasVisibleText: effectiveHasVisibleText,
            isDraftingProse: isDraftingProse,
            timingPhase: activity.timingPhase,
            isSettling: isSettling,
            isStopping: isStopping,
            awaitingApproval: awaitingApproval,
            hasSandboxPrep: false,
            hasSubagents: !activity.subagents.isEmpty,
            hasActiveScript: activity.activeScript != nil,
            hasPRGateLive: activity.prGateLive != nil,
            hasAlertNotices: false,
            isQuietOrStuck: activity.quiet,
            stepsExpandedByUser: false
        )
        let useCompactRibbon = canCompactToRibbon && !ribbonStepsExpanded

        VStack(alignment: .leading, spacing: 8) {
            // Speaker header: animated character, phase pill, live timer, stop
            HStack(spacing: 8) {
                PersonaCharacterAvatarView(
                    name: speakerName,
                    persona: persona,
                    harness: harness,
                    client: client,
                    state: characterState,
                    size: 26,
                    active: !isStopping && !isSettling
                )
                Text(speakerName)
                    .font(.subheadline.weight(.semibold))
                    .lineLimit(1)

                HStack(spacing: 4) {
                    LivePulseDot(color: stageTint, size: 5, active: !isStopping && !isSettling)
                    Text(phaseBadge(activity: activity))
                        .font(.caption2.weight(.semibold))
                        .foregroundStyle(stageTint)
                }
                .padding(.horizontal, 7)
                .padding(.vertical, 2)
                .background(stageTint.opacity(0.12), in: Capsule())

                if let liveTimerMs {
                    Text(ChatTurnActivity.formatSpan(ms: liveTimerMs))
                        .font(.caption.monospacedDigit())
                        .foregroundStyle(.secondary)
                }

                Spacer(minLength: 4)

                if let onStop, !isSettling {
                    Button(role: .destructive, action: onStop) {
                        Image(systemName: "stop.circle.fill")
                            .font(.title3)
                    }
                    .buttonStyle(.plain)
                    .disabled(isStopping)
                    .accessibilityLabel("Stop turn")
                }
            }

            // Streamed text stays pinned above the bottom diorama (0 pt vertical drift)
            streamedContent()

            if showOpeningLine, let opening = activity.openingLine, !opening.isEmpty {
                Text(opening)
                    .font(.callout)
                    .foregroundStyle(.secondary)
            }

            VStack(alignment: .leading, spacing: 0) {
                if useCompactRibbon {
                    compactDraftingRibbon(
                        activity: activity,
                        sceneKind: effectiveSceneKind,
                        stageTint: stageTint
                    )
                    .transition(.opacity)
                } else {
                    cockpitCard(
                        activity: activity,
                        sceneKind: effectiveSceneKind,
                        stageTint: stageTint,
                        planProgress: planProgress,
                        folded: folded,
                        displaySteps: displaySteps,
                        canCollapseToRibbon: canCompactToRibbon && ribbonStepsExpanded
                    )
                    .transition(.opacity)
                }
            }
            .animation(reduceMotion ? nil : .spring(response: 0.26, dampingFraction: 0.88), value: useCompactRibbon)

            // Collapsible live thinking blocks
            if !activity.thinkingBlocks.isEmpty || activeThinkingDetail != nil {
                DisclosureGroup(isExpanded: $showThinking) {
                    VStack(alignment: .leading, spacing: 8) {
                        ForEach(activity.thinkingBlocks) { block in
                            VStack(alignment: .leading, spacing: 2) {
                                if let heading = block.heading, !heading.isEmpty {
                                    Text(heading)
                                        .font(.caption.weight(.semibold))
                                        .foregroundStyle(.secondary)
                                }
                                Text(block.text)
                                    .font(.caption)
                                    .foregroundStyle(.secondary)
                                    .textSelection(.enabled)
                            }
                        }
                        if let detail = activeThinkingDetail, !detail.isEmpty {
                            Text(detail)
                                .font(.caption)
                                .foregroundStyle(.secondary)
                        }
                    }
                    .padding(.top, 4)
                } label: {
                    HStack(spacing: 6) {
                        Image(systemName: "sparkles")
                            .font(.caption)
                            .foregroundStyle(.purple)
                        Text(activity.thinkingBlocks.isEmpty
                             ? "Thinking…"
                             : "Thinking (\(activity.thinkingBlocks.count))")
                            .font(.caption.weight(.medium))
                            .foregroundStyle(.secondary)
                    }
                }
                .padding(.horizontal, 4)
            }
        }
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
        .onReceive(timer) { tick in
            now = tick
        }
    }

    private func compactDraftingRibbon(
        activity: ChatTurnActivity,
        sceneKind: ActivitySceneKind,
        stageTint: Color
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
                .fill(Color.secondary.opacity(0.18))
                .frame(width: 1)

            HStack(spacing: 8) {
                Text(label)
                    .font(.caption.weight(.medium))
                    .foregroundStyle(.secondary)
                    .lineLimit(1)

                Spacer(minLength: 4)

                if !activity.steps.isEmpty {
                    Button {
                        withAnimation(reduceMotion ? nil : .easeInOut(duration: 0.18)) {
                            ribbonStepsExpanded = true
                        }
                    } label: {
                        HStack(spacing: 3) {
                            Text("\(activity.steps.count) \(activity.steps.count == 1 ? "step" : "steps")")
                            Image(systemName: "chevron.down")
                                .font(.caption2.weight(.semibold))
                        }
                        .font(.caption2.weight(.medium))
                        .foregroundStyle(.secondary)
                    }
                    .buttonStyle(.plain)
                }
            }
            .padding(.horizontal, 10)
        }
        .frame(height: 38)
        .frame(maxWidth: .infinity, alignment: .leading)
        .clipShape(RoundedRectangle(cornerRadius: 12))
        .background {
            RoundedRectangle(cornerRadius: 12)
                .fill(Color(.secondarySystemBackground))
        }
        .overlay(
            RoundedRectangle(cornerRadius: 12)
                .stroke(isSettling ? Color.secondary.opacity(0.25) : stageTint.opacity(0.24), lineWidth: 1)
        )
    }

    private func cockpitCard(
        activity: ChatTurnActivity,
        sceneKind: ActivitySceneKind,
        stageTint: Color,
        planProgress: ChatPlanProgress?,
        folded: (earlier: Int, shown: [ChatTurnStep], later: Int),
        displaySteps: [ChatTurnStep],
        canCollapseToRibbon: Bool
    ) -> some View {
        VStack(alignment: .leading, spacing: 0) {
            ActivitySceneStageSplitLayout {
                ActivitySceneView(
                    kind: sceneKind,
                    stopping: isStopping || isSettling,
                    width: 136,
                    height: 76,
                    stageStyle: .diorama(tint: stageTint, ambientPulse: !isStopping && !isSettling, fillWidth: true)
                )
                Rectangle()
                    .fill(Color.secondary.opacity(0.18))
                telemetry(activity: activity, canCollapseToRibbon: canCollapseToRibbon)
            }

            // The harness sees a script as one tool call; its inner calls only show up here.
            if let script = activity.activeScript {
                Divider()
                ChatLiveScriptView(script: script, now: now, live: !isStopping)
                    .padding(.horizontal, 12)
                    .padding(.vertical, 8)
            }

            // Plan checklist progress bar (when set_plan / TodoWrite was used)
            if let plan = planProgress {
                Divider()
                VStack(alignment: .leading, spacing: 4) {
                    HStack {
                        Label("Plan", systemImage: "list.bullet.clipboard")
                            .font(.caption2.weight(.semibold))
                            .foregroundStyle(.secondary)
                        Spacer()
                        Text(plan.progressLabel)
                            .font(.caption2.monospacedDigit())
                            .foregroundStyle(.secondary)
                    }
                    ProgressView(value: Double(plan.completed), total: Double(max(1, plan.total)))
                        .tint(plan.failed > 0 ? .orange : .accentColor)
                }
                .padding(.horizontal, 12)
                .padding(.vertical, 8)
            }

            if !displaySteps.isEmpty {
                Divider()
                VStack(alignment: .leading, spacing: 6) {
                    if !showAllSteps && folded.earlier > 0 {
                        Button("Show \(folded.earlier) earlier step\(folded.earlier == 1 ? "" : "s")") {
                            withAnimation(.easeInOut(duration: 0.2)) { showAllSteps = true }
                        }
                        .font(.caption.weight(.medium))
                    }
                    ForEach(displaySteps, id: \.key) { step in
                        ChatTurnStepRowView(step: step, live: !isStopping)
                    }
                    if !showAllSteps && folded.later > 0 {
                        Text("+\(folded.later) planned")
                            .font(.caption2)
                            .foregroundStyle(.secondary)
                            .padding(.leading, 22)
                    }
                }
                .padding(.horizontal, 12)
                .padding(.vertical, 9)
            }
        }
        .clipShape(RoundedRectangle(cornerRadius: 12))
        .background {
            // The shadow sits on the static backdrop, not the container: shadowing the
            // container would re-render the animated stage offscreen every frame.
            RoundedRectangle(cornerRadius: 12)
                .fill(Color(.secondarySystemBackground))
                .shadow(color: (isStopping || isSettling) ? .clear : stageTint.opacity(0.08), radius: 10, y: 2)
        }
        .overlay(
            RoundedRectangle(cornerRadius: 12)
                .stroke((isStopping || isSettling) ? Color.secondary.opacity(0.25) : stageTint.opacity(0.28), lineWidth: 1)
        )
    }

    private func telemetry(activity: ChatTurnActivity, canCollapseToRibbon: Bool) -> some View {
        let headline: String = {
            if isStopping { return "Stopping turn…" }
            if isSettling { return "Finishing turn…" }
            if awaitingApproval { return "Waiting for your approval" }
            let raw = activity.status.phrase
            guard !raw.isEmpty else { return "Working on it…" }
            return raw.prefix(1).uppercased() + raw.dropFirst() + "…"
        }()

        return VStack(alignment: .leading, spacing: 6) {
            HStack(spacing: 6) {
                Text(headline)
                    .font(.subheadline.weight(.semibold))
                    .foregroundStyle(isStopping ? .secondary : .primary)
                    .lineLimit(2)

                if canCollapseToRibbon {
                    Spacer(minLength: 4)
                    Button {
                        withAnimation(reduceMotion ? nil : .easeInOut(duration: 0.18)) {
                            ribbonStepsExpanded = false
                        }
                    } label: {
                        HStack(spacing: 2) {
                            Text("Compact")
                            Image(systemName: "chevron.up")
                                .font(.caption2.weight(.semibold))
                        }
                        .font(.caption2.weight(.medium))
                        .foregroundStyle(.secondary)
                    }
                    .buttonStyle(.plain)
                }
            }

            if !isStopping, let target = activity.activeTarget, !target.isEmpty {
                HStack(spacing: 5) {
                    Image(systemName: activity.status.sceneKind.sfSymbol)
                        .font(.system(size: 10, weight: .medium))
                        .foregroundStyle(activity.status.sceneKind.tintColor)
                    Text(target)
                        .font(.caption2.monospaced().weight(.medium))
                        .foregroundStyle(.secondary)
                        .lineLimit(1)
                        .truncationMode(.middle)
                }
                .padding(.horizontal, 7)
                .padding(.vertical, 3)
                .background(Color(.tertiarySystemBackground), in: RoundedRectangle(cornerRadius: 5))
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

            if let line = secondaryTimingLine(activity: activity) {
                Text(line)
                    .font(.caption2.monospacedDigit())
                    .foregroundStyle(.tertiary)
                    .lineLimit(1)
            }

            if activity.quiet && !isStopping {
                Label("Still working — no new events for a bit.", systemImage: "hourglass")
                    .font(.caption2.weight(.medium))
                    .foregroundStyle(.orange)
            }
        }
        .animation(reduceMotion ? nil : .easeOut(duration: 0.22), value: activity.activeTarget)
        .padding(.horizontal, 12)
        .padding(.vertical, 10)
        .frame(maxWidth: .infinity, alignment: .leading)
    }

    private func secondaryTimingLine(activity: ChatTurnActivity) -> String? {
        var parts: [String] = []
        if let total = activity.elapsedMs, let phase = activity.phaseElapsedMs, total - phase >= 1000 {
            parts.append("Total \(ChatTurnActivity.formatSpan(ms: total))")
        }
        if activity.thinkingDurationMs >= 1000 {
            let same = activity.timingPhase == .thinking
                && activity.phaseElapsedMs.map { abs(activity.thinkingDurationMs - $0) < 1000 } == true
            if !same {
                parts.append("Thought \(ChatTurnActivity.formatSpan(ms: activity.thinkingDurationMs))")
            }
        }
        if activity.toolCallCount > 0 {
            parts.append("\(activity.toolCallCount) \(activity.toolCallCount == 1 ? "tool" : "tools")")
        }
        return parts.isEmpty ? nil : parts.joined(separator: " · ")
    }

    /// The desktop's stage tint: amber when the turn needs the person or has gone quiet, green
    /// for tests and builds, else the persona's colour.
    private func stageTint(activity: ChatTurnActivity) -> Color {
        if isStopping { return .secondary }
        if isSettling { return .green }
        if awaitingApproval || activity.quiet { return .orange }
        switch activity.status.sceneKind {
        case .tests, .build: return .green
        default: break
        }
        return persona.map { Color(personaHex: $0.color) } ?? .accentColor
    }

    private func phaseBadge(activity: ChatTurnActivity) -> String {
        if isStopping { return "Stopping" }
        if isSettling { return "Finishing" }
        if awaitingApproval { return "Needs you" }
        if isDraftingProse && activity.timingPhase != .tool { return "Drafting" }
        switch activity.timingPhase {
        case .thinking: return "Thinking"
        case .tool: return "Working"
        case .writingReply: return "Drafting"
        }
    }
}

extension ChatLiveActivityCardView where StreamedContent == EmptyView {
    init(
        speakerName: String,
        events: [API.RunEvent],
        since: String?,
        awaitingApproval: Bool,
        onStop: (() -> Void)?,
        persona: API.PersonaSummary? = nil,
        harness: API.Harness? = nil,
        client: APIClient? = nil,
        isStopping: Bool = false,
        isSettling: Bool = false,
        isDraftingProse: Bool = false,
        hasVisibleText: Bool = false,
        showOpeningLine: Bool = true
    ) {
        self.speakerName = speakerName
        self.events = events
        self.since = since
        self.awaitingApproval = awaitingApproval
        self.onStop = onStop
        self.persona = persona
        self.harness = harness
        self.client = client
        self.isStopping = isStopping
        self.isSettling = isSettling
        self.isDraftingProse = isDraftingProse
        self.hasVisibleText = hasVisibleText
        self.showOpeningLine = showOpeningLine
        self.streamedContent = { EmptyView() }
    }
}

/// A calm sonar dot for live phases and the active step; Reduce Motion leaves it still.
private struct LivePulseDot: View {
    let color: Color
    var size: CGFloat = 6
    var active: Bool = true

    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @State private var pulsing = false

    var body: some View {
        let shouldPulse = active && !reduceMotion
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
        .onAppear { if shouldPulse { pulsing = true } }
        .onChange(of: shouldPulse) { _, live in pulsing = live }
        .accessibilityHidden(true)
    }
}

// MARK: - Finished Turn Steps Card in History (Matches Desktop ChatTurnStepsCardView)

struct ChatTurnStepsCardView: View {
    let events: [API.RunEvent]
    let outcome: ChatTurnOutcome
    let since: String?
    let until: String?
    let end: TimeInterval?

    @State private var expanded = false
    @State private var showAllEarlier = false
    @State private var showThinking = false

    var body: some View {
        let turn = ChatTurnActivity.finishedTurn(
            events: events.map(ChatRunEvent.init),
            outcome: outcome,
            since: since,
            until: until,
            end: end
        )
        if !turn.steps.isEmpty || !turn.thinkingBlocks.isEmpty {
            VStack(alignment: .leading, spacing: 6) {
                if !turn.steps.isEmpty {
                    let failureFold = outcome == .failed && !showAllEarlier
                        ? ChatTurnActivity.foldStepsFromFailure(turn.steps)
                        : (earlier: 0, shown: turn.steps)
                    let summary = ChatTurnActivity.finishedSummary(
                        outcome: outcome,
                        stepCount: turn.steps.count,
                        durationMs: turn.durationMs,
                        thinkingDurationMs: turn.thinkingDurationMs
                    )

                    VStack(alignment: .leading, spacing: 0) {
                        Button {
                            withAnimation(.easeInOut(duration: 0.2)) { expanded.toggle() }
                        } label: {
                            HStack(spacing: 6) {
                                Image(systemName: outcomeIcon)
                                    .font(.caption)
                                    .foregroundStyle(outcomeColor)
                                Text(summary.isEmpty ? "\(turn.steps.count) steps" : summary)
                                    .font(.caption.weight(.medium))
                                    .foregroundStyle(.secondary)
                                    .lineLimit(1)
                                Spacer()
                                Image(systemName: expanded ? "chevron.up" : "chevron.down")
                                    .font(.caption2)
                                    .foregroundStyle(.tertiary)
                            }
                            .padding(.horizontal, 10)
                            .padding(.vertical, 7)
                        }
                        .buttonStyle(.plain)

                        if expanded {
                            Divider()
                            VStack(alignment: .leading, spacing: 6) {
                                if failureFold.earlier > 0 {
                                    Button("Show \(failureFold.earlier) earlier step\(failureFold.earlier == 1 ? "" : "s")") {
                                        showAllEarlier = true
                                    }
                                    .font(.caption)
                                }
                                ForEach(failureFold.shown, id: \.key) { step in
                                    ChatTurnStepRowView(step: step)
                                    if let script = turn.script(for: step) {
                                        ChatFinishedScriptView(script: script)
                                            .padding(.leading, 20)
                                    }
                                }
                            }
                            .padding(.horizontal, 10)
                            .padding(.vertical, 8)
                        }
                    }
                    .background(Color(.secondarySystemBackground), in: RoundedRectangle(cornerRadius: 10))
                    .overlay(
                        RoundedRectangle(cornerRadius: 10)
                            .stroke(outcome == .failed ? Color.red.opacity(0.35) : Color.secondary.opacity(0.18), lineWidth: 1)
                    )
                }

                if !turn.thinkingBlocks.isEmpty {
                    DisclosureGroup(isExpanded: $showThinking) {
                        VStack(alignment: .leading, spacing: 6) {
                            ForEach(turn.thinkingBlocks) { block in
                                VStack(alignment: .leading, spacing: 2) {
                                    if let heading = block.heading, !heading.isEmpty {
                                        Text(heading)
                                            .font(.caption.weight(.semibold))
                                            .foregroundStyle(.secondary)
                                    }
                                    Text(block.text)
                                        .font(.caption)
                                        .foregroundStyle(.secondary)
                                        .textSelection(.enabled)
                                }
                            }
                        }
                        .padding(.top, 4)
                    } label: {
                        HStack(spacing: 5) {
                            Image(systemName: "sparkles")
                                .font(.caption2)
                                .foregroundStyle(.purple)
                            if let ms = turn.thinkingDurationMs, ms >= 1000 {
                                Text("Thought for \(ChatTurnActivity.formatSpan(ms: ms))")
                                    .font(.caption)
                                    .foregroundStyle(.secondary)
                            } else {
                                Text("Thinking (\(turn.thinkingBlocks.count))")
                                    .font(.caption)
                                    .foregroundStyle(.secondary)
                            }
                        }
                    }
                    .padding(.horizontal, 8)
                }

                if outcome == .stopped {
                    Text("Stopped before it replied.")
                        .font(.caption2)
                        .italic()
                        .foregroundStyle(.secondary)
                }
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

    private var outcomeColor: Color {
        switch outcome {
        case .done: .green
        case .failed: .red
        case .stopped: .secondary
        }
    }
}

// MARK: - Single Step Row

struct ChatTurnStepRowView: View {
    let step: ChatTurnStep
    /// A step in a running turn: its active step pulses, as on the desktop.
    var live: Bool = false

    var body: some View {
        VStack(alignment: .leading, spacing: 3) {
            HStack(alignment: .firstTextBaseline, spacing: 6) {
                Group {
                    if step.state == .active && live {
                        LivePulseDot(color: .accentColor, size: 6)
                            .alignmentGuide(.firstTextBaseline) { $0[VerticalAlignment.center] + 4 }
                    } else {
                        Image(systemName: stepIcon(step.state))
                            .font(.caption)
                            .foregroundStyle(stepColor(step.state))
                    }
                }
                .frame(width: 14)

                Text(step.title)
                    .font(.caption)
                    .foregroundStyle(step.state == .planned ? .tertiary : .primary)
                    .lineLimit(2)

                if let detail = step.detail, !detail.isEmpty {
                    Text("· \(detail)")
                        .font(.caption2)
                        .foregroundStyle(.secondary)
                        .lineLimit(1)
                }

                Spacer(minLength: 4)

                if step.state != .active, let started = step.startedAt, let ended = step.endedAt {
                    let ms = Int((ended - started) * 1000)
                    if ms >= 1000 {
                        Text(ChatTurnActivity.formatSpan(ms: ms))
                            .font(.caption2.monospacedDigit())
                            .foregroundStyle(.tertiary)
                    }
                }
            }

            if let intent = step.intent, !intent.isEmpty {
                HStack(alignment: .top, spacing: 5) {
                    if let tag = step.tag {
                        Text(tag == .surprise ? "Surprise" : "New approach")
                            .font(.caption2.weight(.semibold))
                            .padding(.horizontal, 5)
                            .padding(.vertical, 1)
                            .background(
                                (tag == .surprise ? Color.orange : Color.purple).opacity(0.18),
                                in: Capsule()
                            )
                            .foregroundStyle(tag == .surprise ? .orange : .purple)
                    }
                    Text(intent)
                        .font(.caption2)
                        .foregroundStyle(.secondary)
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

    private func stepColor(_ state: ChatStepState) -> Color {
        switch state {
        case .done: .green
        case .active: .accentColor
        case .failed: .red
        case .planned: .secondary
        }
    }
}

// MARK: - Code Mode Scripts (`run_script`)

/// The running script's tool calls, one row each, so a phone shows what the fan-out is
/// waiting on instead of a single opaque "running a script" step.
struct ChatLiveScriptView: View {
    let script: ChatScriptRun
    let now: Date
    var live: Bool = true

    var body: some View {
        VStack(alignment: .leading, spacing: 5) {
            HStack(spacing: 5) {
                Image(systemName: ActivitySceneKind.script.sfSymbol)
                    .font(.system(size: 10, weight: .semibold))
                    .foregroundStyle(ActivitySceneKind.script.tintColor)
                Text("Script · \(script.runningCallCount) running · \(script.doneCallCount) done")
                    .font(.caption2.weight(.semibold))
                    .foregroundStyle(.secondary)
                    .lineLimit(1)
                Spacer(minLength: 4)
                if let clock = script.clockLabel(now: now) {
                    Text(clock)
                        .font(.caption2.monospacedDigit())
                        .foregroundStyle(.tertiary)
                }
            }

            ForEach(script.calls) { call in
                HStack(spacing: 6) {
                    Group {
                        if !call.done {
                            LivePulseDot(color: .accentColor, size: 5, active: live)
                        } else {
                            Image(systemName: call.ok ? "checkmark.circle.fill" : "xmark.circle.fill")
                                .font(.caption2)
                                .foregroundStyle(call.ok ? .green : .red)
                        }
                    }
                    .frame(width: 14)
                    Text(ChatTurnActivity.bareTool(call.tool))
                        .font(.caption2.monospaced())
                        .lineLimit(1)
                        .truncationMode(.middle)
                    Spacer(minLength: 4)
                    Text(call.done ? call.durationMs.map(ChatScriptRun.formatMs) ?? "" : "running")
                        .font(.caption2.monospacedDigit())
                        .foregroundStyle(.secondary)
                }
            }

            Text(callBudgetLabel)
                .font(.caption2)
                .foregroundStyle(.tertiary)
        }
    }

    private var callBudgetLabel: String {
        let count = script.calls.count
        if let max = script.maxToolCalls { return "Read-only tools · \(count) of \(max) calls" }
        return "Read-only tools · \(count) \(count == 1 ? "call" : "calls")"
    }
}

/// A finished script under its step: why it failed, or which tools it called and whether
/// it read outside content the agent must treat as untrusted.
struct ChatFinishedScriptView: View {
    let script: ChatScriptRun

    var body: some View {
        VStack(alignment: .leading, spacing: 3) {
            if script.status.failed {
                if let message = script.errorMessage {
                    Text(message)
                        .font(.caption2)
                        .foregroundStyle(.red)
                        .lineLimit(2)
                }
            } else {
                if script.tainted {
                    Text(script.taintSources.isEmpty
                         ? "untrusted"
                         : "untrusted · \(script.taintSources.joined(separator: ", "))")
                        .font(.caption2.weight(.semibold))
                        .lineLimit(1)
                        .padding(.horizontal, 6)
                        .padding(.vertical, 1)
                        .background(Color.orange.opacity(0.16), in: Capsule())
                        .foregroundStyle(.orange)
                }
                if !script.calls.isEmpty {
                    Text(callList)
                        .font(.caption2.monospaced())
                        .foregroundStyle(.secondary)
                        .lineLimit(1)
                        .truncationMode(.tail)
                }
            }
        }
    }

    /// "get_pr_diff 140ms · list_pr_checks 220ms", tight enough for one phone line.
    private var callList: String {
        script.calls.map { call in
            let tool = ChatTurnActivity.bareTool(call.tool)
            guard let ms = call.durationMs else { return tool }
            return "\(tool) \(ChatScriptRun.formatMs(ms).replacingOccurrences(of: " ", with: ""))"
        }
        .joined(separator: " · ")
    }
}

// MARK: - Code Changes Card (Files Changed During Turn)

struct ChatCodeChangesCardView: View {
    let changes: [API.ChatCodeChange]
    let branch: String?

    @State private var expanded = false
    @State private var selectedFile: API.ChatCodeChange?

    var body: some View {
        let totalAdd = changes.reduce(0) { $0 + $1.additions }
        let totalDel = changes.reduce(0) { $0 + $1.deletions }

        VStack(alignment: .leading, spacing: 0) {
            Button {
                withAnimation(.easeInOut(duration: 0.2)) { expanded.toggle() }
            } label: {
                HStack(spacing: 6) {
                    Image(systemName: "doc.badge.gearshape")
                        .font(.caption)
                        .foregroundStyle(.indigo)
                    Text("\(changes.count) file\(changes.count == 1 ? "" : "s") changed")
                        .font(.caption.weight(.semibold))
                    if let branch, !branch.isEmpty {
                        Text(branch)
                            .font(.caption2.monospaced())
                            .foregroundStyle(.secondary)
                            .lineLimit(1)
                    }
                    Spacer()
                    if totalAdd > 0 {
                        Text("+\(totalAdd)")
                            .font(.caption2.monospacedDigit().weight(.semibold))
                            .foregroundStyle(.green)
                    }
                    if totalDel > 0 {
                        Text("-\(totalDel)")
                            .font(.caption2.monospacedDigit().weight(.semibold))
                            .foregroundStyle(.red)
                    }
                    Image(systemName: expanded ? "chevron.up" : "chevron.down")
                        .font(.caption2)
                        .foregroundStyle(.tertiary)
                }
                .padding(.horizontal, 10)
                .padding(.vertical, 8)
            }
            .buttonStyle(.plain)

            if expanded {
                Divider()
                VStack(alignment: .leading, spacing: 4) {
                    ForEach(changes, id: \.path) { change in
                        Button {
                            if change.patch != nil { selectedFile = change }
                        } label: {
                            HStack(spacing: 6) {
                                Text(change.path)
                                    .font(.caption.monospaced())
                                    .foregroundStyle(.primary)
                                    .lineLimit(1)
                                    .truncationMode(.middle)
                                Spacer()
                                if change.additions > 0 {
                                    Text("+\(change.additions)")
                                        .font(.caption2.monospacedDigit())
                                        .foregroundStyle(.green)
                                }
                                if change.deletions > 0 {
                                    Text("-\(change.deletions)")
                                        .font(.caption2.monospacedDigit())
                                        .foregroundStyle(.red)
                                }
                                if change.patch != nil {
                                    Image(systemName: "chevron.right")
                                        .font(.caption2)
                                        .foregroundStyle(.tertiary)
                                }
                            }
                            .padding(.vertical, 4)
                        }
                        .buttonStyle(.plain)
                    }
                }
                .padding(.horizontal, 10)
                .padding(.vertical, 6)
            }
        }
        .background(Color(.secondarySystemBackground), in: RoundedRectangle(cornerRadius: 10))
        .overlay(
            RoundedRectangle(cornerRadius: 10)
                .stroke(Color.secondary.opacity(0.18), lineWidth: 1)
        )
        .sheet(item: Binding(
            get: { selectedFile.map { IdentifiableCodeChange(change: $0) } },
            set: { selectedFile = $0?.change }
        )) { item in
            NavigationStack {
                ScrollView {
                    if let patch = item.change.patch,
                       case .success(let diffSpec) = ChatDiffSpec.parse(patch) {
                        ChatDiffCardView(spec: diffSpec)
                            .padding()
                    } else {
                        Text(item.change.patch ?? "No diff available.")
                            .font(.caption.monospaced())
                            .padding()
                    }
                }
                .navigationTitle((item.change.path as NSString).lastPathComponent)
                .navigationBarTitleDisplayMode(.inline)
                .toolbar {
                    ToolbarItem(placement: .topBarTrailing) {
                        Button("Done") { selectedFile = nil }
                    }
                }
            }
        }
    }
}

private struct IdentifiableCodeChange: Identifiable {
    var id: String { change.path }
    let change: API.ChatCodeChange
}

// MARK: - Inline Push Request Card

struct ChatPushRequestCardView: View {
    let request: API.PushRequest
    let client: APIClient?
    let onUpdated: () -> Void

    @State private var busy = false
    @State private var errorMessage: String?

    private var isPending: Bool { request.state.rawValue == "pending" }

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            HStack(spacing: 6) {
                Image(systemName: "arrow.triangle.pull")
                    .font(.subheadline.weight(.semibold))
                    .foregroundStyle(.teal)
                Text(request.title.isEmpty ? "Push & Pull Request" : request.title)
                    .font(.subheadline.weight(.semibold))
                    .lineLimit(2)
                Spacer()
                statusPill
            }

            Text(ChatCardDisplay.pushSummary(
                branch: request.branch,
                commitCount: request.commits.count,
                fileCount: request.files.count
            ))
            .font(.caption.monospaced())
            .foregroundStyle(.secondary)

            if let report = request.gateReport {
                let failed = report.failedCount > 0
                let running = request.state.rawValue == "staging" || report.status == .running || report.runningCount > 0
                HStack(spacing: 6) {
                    Image(systemName: failed ? "exclamationmark.shield.fill" : (running ? "shield.lefthalf.filled" : "checkmark.shield.fill"))
                        .foregroundStyle(failed ? .red : (running ? .accentColor : .green))
                    Text(failed ? "\(report.failedCount) PR gate\(report.failedCount == 1 ? "" : "s") failed" : (running ? "Verifying PR quality gates…" : "\(report.passedCount)/\(max(report.totalCount, report.checks.count)) PR gates passed"))
                        .font(.caption.weight(.semibold))
                        .foregroundStyle(failed ? .red : .primary)
                    Spacer()
                    if let remLabel = PRGateConfigDisplay.remediationStatusLabel(for: report) {
                        Text(remLabel)
                            .font(.caption2.weight(.medium))
                            .foregroundStyle(.secondary)
                    } else if let preset = report.preset, !preset.isEmpty {
                        Text(preset.capitalized)
                            .font(.caption2.weight(.medium))
                            .foregroundStyle(.secondary)
                    }
                }
                .padding(.horizontal, 8)
                .padding(.vertical, 5)
                .background((failed ? Color.red : Color.green).opacity(0.1), in: RoundedRectangle(cornerRadius: 7))
            }

            if let prUrl = request.prUrl, let url = URL(string: prUrl) {
                Link(destination: url) {
                    Label(
                        request.prNumber.map { "Pull Request #\($0)" } ?? "Open Pull Request",
                        systemImage: "arrow.up.right.square"
                    )
                    .font(.caption.weight(.semibold))
                }
            }

            if let err = request.error, !err.isEmpty {
                Text(err)
                    .font(.caption)
                    .foregroundStyle(.red)
            }
            if let errorMessage {
                Text(errorMessage)
                    .font(.caption)
                    .foregroundStyle(.red)
            }

            if isPending {
                let isInconclusiveEnv = PRGateConfigDisplay.isInconclusiveEnvironmentReport(request.gateReport)
                let gatesFailed = request.gateReport?.status == .failed && request.gateReport?.requireOverride == true
                let canFixGates = PRGateConfigDisplay.canRemediateGates(request.gateReport)
                HStack(spacing: 8) {
                    if canFixGates {
                        Button {
                            Task { await remediateGates() }
                        } label: {
                            Label(busy ? "Sending…" : "Fix Gates", systemImage: "wrench.and.screwdriver.fill")
                                .font(.caption.weight(.semibold))
                        }
                        .buttonStyle(.borderedProminent)
                        .controlSize(.small)
                        .disabled(busy || client == nil)
                    }

                    Button {
                        Task { await decide(.push, overrideGates: gatesFailed ? true : nil) }
                    } label: {
                        Label(
                            isInconclusiveEnv
                                ? "Proceed (CI Verifies)"
                                : (gatesFailed ? "Override Gates & Push" : "Push & Open PR"),
                            systemImage: isInconclusiveEnv ? "exclamationmark.triangle.fill" : "arrow.up.circle.fill"
                        )
                        .font(.caption.weight(.semibold))
                    }
                    .buttonStyle(.borderedProminent)
                    .tint(isInconclusiveEnv ? .orange : (gatesFailed ? .red : nil))
                    .controlSize(.small)
                    .disabled(busy || client == nil)

                    Button(role: .destructive) {
                        Task { await decide(.deny) }
                    } label: {
                        Text("Decline")
                            .font(.caption.weight(.semibold))
                    }
                    .buttonStyle(.bordered)
                    .controlSize(.small)
                    .disabled(busy || client == nil)
                }
            }
        }
        .padding(12)
        .background(Color(.secondarySystemBackground), in: RoundedRectangle(cornerRadius: 12))
        .overlay(
            RoundedRectangle(cornerRadius: 12)
                .stroke(isPending ? Color.teal.opacity(0.4) : Color.secondary.opacity(0.18), lineWidth: 1)
        )
    }

    private var statusPill: some View {
        let state = request.state.rawValue
        let color: Color = switch state {
        case "pushed", "merged": .green
        case "denied", "failed": .red
        case "pending": .orange
        default: .secondary
        }
        return Text(state.capitalized)
            .font(.caption2.weight(.semibold))
            .padding(.horizontal, 7)
            .padding(.vertical, 2)
            .background(color.opacity(0.16), in: Capsule())
            .foregroundStyle(color)
    }

    private func decide(_ decision: API.PushRequestDecision.Decision, overrideGates: Bool? = nil) async {
        guard let client else { return }
        busy = true
        errorMessage = nil
        defer { busy = false }
        do {
            _ = try await client.send(API.decidePushRequest(
                id: request.id,
                body: API.PushRequestDecision(decision: decision, overrideGates: overrideGates)
            ))
            onUpdated()
        } catch {
            errorMessage = (error as? APIError)?.userMessage ?? error.localizedDescription
        }
    }

    private func remediateGates() async {
        guard let client else { return }
        busy = true
        errorMessage = nil
        defer { busy = false }
        do {
            _ = try await client.send(API.remediatePushRequestGates(id: request.id))
            onUpdated()
        } catch {
            errorMessage = (error as? APIError)?.userMessage ?? error.localizedDescription
        }
    }
}

// MARK: - Inline Tool Approval Cards

struct ChatToolApprovalCardView: View {
    let approval: API.Approval
    let client: APIClient?
    let onDecided: () -> Void

    @State private var busy = false
    @State private var errorMessage: String?

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            HStack(spacing: 6) {
                Image(systemName: "hand.raised.fill")
                    .foregroundStyle(.orange)
                Text("Approval Needed")
                    .font(.subheadline.weight(.semibold))
                Spacer()
                Text(approval.scope)
                    .font(.caption2.monospaced())
                    .padding(.horizontal, 6)
                    .padding(.vertical, 2)
                    .background(Color.orange.opacity(0.15), in: Capsule())
                    .foregroundStyle(.orange)
            }

            Text(approval.actionSummary)
                .font(.callout)

            if !approval.riskSummary.isEmpty {
                Text(approval.riskSummary)
                    .font(.caption)
                    .foregroundStyle(.secondary)
            }

            if let preview = approval.actionPreview, !preview.isEmpty {
                ScrollView(.horizontal, showsIndicators: false) {
                    Text(preview)
                        .font(.caption.monospaced())
                        .padding(8)
                }
                .background(Color(.tertiarySystemBackground), in: RoundedRectangle(cornerRadius: 8))
            }

            if let errorMessage {
                Text(errorMessage)
                    .font(.caption)
                    .foregroundStyle(.red)
            }

            HStack(spacing: 8) {
                Button {
                    Task { await decide("approved") }
                } label: {
                    Label("Approve", systemImage: "checkmark.circle.fill")
                        .font(.caption.weight(.semibold))
                }
                .buttonStyle(.borderedProminent)
                .tint(.green)
                .controlSize(.small)
                .disabled(busy || client == nil)

                Button(role: .destructive) {
                    Task { await decide("denied") }
                } label: {
                    Label("Deny", systemImage: "xmark.circle.fill")
                        .font(.caption.weight(.semibold))
                }
                .buttonStyle(.bordered)
                .controlSize(.small)
                .disabled(busy || client == nil)
            }
        }
        .padding(12)
        .background(Color.orange.opacity(0.08), in: RoundedRectangle(cornerRadius: 12))
        .overlay(
            RoundedRectangle(cornerRadius: 12)
                .stroke(Color.orange.opacity(0.35), lineWidth: 1)
        )
    }

    private func decide(_ decision: String) async {
        guard let client else { return }
        busy = true
        errorMessage = nil
        defer { busy = false }
        do {
            let payload = try JSONSerialization.data(withJSONObject: ["decision": decision])
            _ = try await client.request("POST", "/api/v1/approvals/\(approval.id)/decision", body: payload)
            onDecided()
        } catch {
            errorMessage = (error as? APIError)?.userMessage ?? error.localizedDescription
        }
    }
}
