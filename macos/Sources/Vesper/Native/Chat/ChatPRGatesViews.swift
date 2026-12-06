import AppKit
import SwiftUI
import VesperCore

// MARK: - Live Animated PR Quality Gates Working Card Section

/// Animated live checklist embedded inside `ChatLiveActivityCardView` whenever the
/// persona (`run_pr_gates`) or runner (`Runner.stage`) is actively evaluating PR quality gates.
struct ChatPRGatesWorkingSectionView: View {
    @Environment(\.vesperTheme) private var theme
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @Environment(\.vesperWindowVisible) private var windowVisible

    let state: ChatPRGateLiveState
    var live: Bool = true
    var now: Date = Date()
    var onInspectLogs: (() -> Void)? = nil
    var onCancelTurn: (() -> Void)? = nil
    var onOpenDraftPR: ((String) -> Void)? = nil

    @State private var expandedFailureIds: Set<String> = []

    private var shouldAnimate: Bool {
        live && state.isRunning && AnimationPolicy.shouldAnimate(
            working: true,
            context: AppPowerState.shared.animationContext(
                reduceMotion: reduceMotion,
                windowVisible: windowVisible
            )
        )
    }

    var body: some View {
        let p = theme.palette
        let accent = statusAccent(p: p)

        VStack(alignment: .leading, spacing: 8) {
            HStack(spacing: 7) {
                ZStack {
                    if shouldAnimate {
                        ChatPulsingStatusDot(color: accent, size: 7, active: true)
                    } else {
                        Image(systemName: shieldIcon)
                            .font(.system(size: 12, weight: .semibold))
                            .foregroundStyle(accent)
                    }
                }
                .frame(width: 16, height: 16)

                Text(headerTitle)
                    .font(.system(size: theme.pointSize(.small), weight: .semibold))
                    .foregroundStyle(p.text)
                    .lineLimit(1)

                if let preset = state.preset, !preset.isEmpty {
                    Text(preset.capitalized)
                        .font(.system(size: theme.pointSize(.micro), weight: .semibold))
                        .foregroundStyle(accent)
                        .padding(.horizontal, 6)
                        .padding(.vertical, 1.5)
                        .background(accent.opacity(0.14), in: Capsule())
                }

                if let src = state.configSource, !src.isEmpty, src != "none" {
                    Text(src)
                        .font(.system(size: theme.pointSize(.micro), design: .monospaced))
                        .foregroundStyle(p.tertiaryText)
                        .lineLimit(1)
                }

                if let prNum = state.draftPRNumber, prNum > 0, let prUrl = state.draftPRURL, !prUrl.isEmpty {
                    Button {
                        onOpenDraftPR?(prUrl)
                    } label: {
                        HStack(spacing: 3) {
                            Image(systemName: "arrow.triangle.pull")
                                .font(.system(size: 9, weight: .semibold))
                            Text("Draft PR #\(prNum)")
                                .font(.system(size: theme.pointSize(.micro), weight: .medium))
                        }
                        .foregroundStyle(p.accent)
                        .padding(.horizontal, 6)
                        .padding(.vertical, 1.5)
                        .background(p.accent.opacity(0.12), in: Capsule())
                    }
                    .buttonStyle(.plain)
                    .help("Open draft backup PR #\(prNum)")
                }

                Spacer(minLength: 6)

                Text("\(state.completedCount)/\(state.totalCount)")
                    .font(.system(size: theme.pointSize(.micro), weight: .semibold, design: .monospaced))
                    .monospacedDigit()
                    .foregroundStyle(p.secondaryText)

                if let ms = state.durationMs, ms > 0 {
                    Text(formatGateDuration(ms))
                        .font(.system(size: theme.pointSize(.micro), design: .monospaced))
                        .monospacedDigit()
                        .foregroundStyle(p.tertiaryText)
                }
            }

            PRGateAnimatedProgressBar(
                passed: state.passedCount,
                failed: state.failedCount,
                skipped: state.skippedCount,
                total: max(state.totalCount, state.checks.count),
                running: shouldAnimate,
                accent: accent
            )

            if state.configModified {
                PRGateConfigModifiedBanner()
            }

            PRGateChecklistContentView(
                checks: state.checks,
                animateRunning: shouldAnimate,
                now: now,
                defaultExpandedFailedCount: 0,
                expandedFailureIds: $expandedFailureIds,
                onInspectLogs: onInspectLogs,
                onCancelTurn: onCancelTurn
            )
        }
        .animation(reduceMotion ? nil : .easeOut(duration: 0.22), value: state.checks)
    }

    private var headerTitle: String {
        if state.isRunning {
            return "Verifying PR quality gates"
        }
        if state.failedCount > 0 {
            return "\(state.failedCount) PR quality gate\(state.failedCount == 1 ? "" : "s") failed"
        }
        return "PR quality gates passed"
    }

    private var shieldIcon: String {
        if state.isRunning { return "shield.lefthalf.filled" }
        if state.failedCount > 0 { return "exclamationmark.shield.fill" }
        return "checkmark.shield.fill"
    }

    private func statusAccent(p: NativePalette) -> Color {
        if state.failedCount > 0 {
            return theme.swiftUIColor("pill-blocked-fg", fallback: .red)
        }
        if let activeLiveness = state.activeCheck?.liveness(now: now) {
            if activeLiveness.isStuck {
                return theme.swiftUIColor("pill-blocked-fg", fallback: .red)
            }
            if activeLiveness.isQuiet {
                return theme.swiftUIColor("state-human", fallback: .orange)
            }
        }
        if state.isRunning {
            return p.accent
        }
        return theme.swiftUIColor("state-done", fallback: .green)
    }
}

// MARK: - Push Request Verification Receipt (Live During Staging & Permanent After)

/// Renders live animated gate progress while a push request is `staging`, and
/// settles into a compact expandable Verification Receipt once staged or shipped.
struct ChatPRGatesReceiptView: View {
    @Environment(\.vesperTheme) private var theme
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @Environment(\.vesperWindowVisible) private var windowVisible

    let report: API.PRGateReport
    var live: Bool = false
    /// The push request's state, for the pipeline's Push stage.
    var pushState: API.PushRequest.State? = nil
    var onOpenDraftPR: ((String) -> Void)? = nil

    @State private var expanded: Bool = false
    @State private var expandedFailureIds: Set<String> = []
    @State private var now: Date = Date()

    private var isRunning: Bool {
        live || report.status == .running || report.runningCount > 0
    }

    private var shouldAnimate: Bool {
        isRunning && AnimationPolicy.shouldAnimate(
            working: true,
            context: AppPowerState.shared.animationContext(
                reduceMotion: reduceMotion,
                windowVisible: windowVisible
            )
        )
    }

    private var showChecklist: Bool {
        expanded || isRunning || report.failedCount > 0
    }

    private var checks: [ChatPRGateCheck] {
        report.checks.map(ChatPRGateCheck.init(from:))
    }

    private var allTier2Reused: Bool {
        let tier2Passed = checks.filter { $0.tier == 2 && $0.status == .passed }
        return !tier2Passed.isEmpty && tier2Passed.allSatisfy(\.reused)
    }

    var body: some View {
        Group {
            if let pipeline = PRGatePipeline(report: report, pushState: pushState) {
                PRGatePipelineView(
                    pipeline: pipeline,
                    report: report,
                    checks: checks,
                    animateRunning: shouldAnimate,
                    now: now,
                    expandedFailureIds: $expandedFailureIds,
                    onOpenDraftPR: onOpenDraftPR
                )
            } else {
                checklistReceipt
            }
        }
        .task(id: isRunning) {
            guard isRunning else { return }
            while !Task.isCancelled {
                try? await Task.sleep(for: .seconds(1))
                guard !Task.isCancelled else { return }
                now = Date()
            }
        }
    }

    /// The single-stage receipt, for reports without a same-turn self-check.
    @ViewBuilder
    private var checklistReceipt: some View {
        let p = theme.palette
        let accent = receiptAccent(p: p)
        let completed = report.passedCount + report.failedCount + report.skippedCount

        VStack(alignment: .leading, spacing: 7) {
            HStack(spacing: 7) {
                Button {
                    withAnimation(reduceMotion ? nil : .easeOut(duration: 0.18)) {
                        expanded.toggle()
                    }
                } label: {
                    HStack(spacing: 7) {
                        if shouldAnimate {
                            ChatPulsingStatusDot(color: accent, size: 6, active: true)
                        } else {
                            Image(systemName: report.failedCount > 0 ? "exclamationmark.shield.fill" : "checkmark.shield.fill")
                                .font(.system(size: 12, weight: .semibold))
                                .foregroundStyle(accent)
                        }

                        Text(summaryHeadline)
                            .font(.system(size: theme.pointSize(.small), weight: .semibold))
                            .foregroundStyle(p.text)
                            .lineLimit(1)

                        if !isRunning && report.failedCount == 0 && allTier2Reused {
                            HStack(spacing: 3) {
                                Image(systemName: "bolt.fill")
                                    .font(.system(size: 8.5, weight: .bold))
                                Text("Reused")
                                    .font(.system(size: theme.pointSize(.micro), weight: .semibold))
                            }
                            .foregroundStyle(theme.swiftUIColor("state-done", fallback: .green))
                            .padding(.horizontal, 5.5)
                            .padding(.vertical, 1)
                            .background(theme.swiftUIColor("state-done", fallback: .green).opacity(0.14), in: Capsule())
                            .help("Tier 2 checks were verified on this exact commit during run_pr_gates and reused instantaneously")
                        } else if let preset = report.preset, !preset.isEmpty {
                            Text(preset.capitalized)
                                .font(.system(size: theme.pointSize(.micro), weight: .medium))
                                .foregroundStyle(accent)
                                .padding(.horizontal, 5)
                                .padding(.vertical, 1)
                                .background(accent.opacity(0.13), in: Capsule())
                        }

                        if let remLabel = PRGateConfigDisplay.remediationStatusLabel(for: report) {
                            Text(remLabel)
                                .font(.system(size: theme.pointSize(.micro), weight: .medium))
                                .foregroundStyle(p.secondaryText)
                                .padding(.horizontal, 5)
                                .padding(.vertical, 1)
                                .background(p.border.opacity(0.45), in: Capsule())
                                .lineLimit(1)
                        }

                        Spacer(minLength: 6)

                        if !(isRunning && (report.draftPrNumber ?? 0) > 0 && (report.draftPrUrl?.isEmpty == false)),
                           let src = report.configSource, !src.isEmpty, src != "none" {
                            Text(src)
                                .font(.system(size: theme.pointSize(.micro), design: .monospaced))
                                .foregroundStyle(p.tertiaryText)
                                .lineLimit(1)
                        }
                    }
                    .contentShape(Rectangle())
                }
                .buttonStyle(.plain)

                if isRunning, let prNum = report.draftPrNumber, prNum > 0, let prUrl = report.draftPrUrl, !prUrl.isEmpty {
                    Button {
                        onOpenDraftPR?(prUrl)
                    } label: {
                        Text("Draft PR #\(prNum)")
                            .font(.system(size: theme.pointSize(.micro), weight: .medium))
                            .foregroundStyle(p.accent)
                            .padding(.horizontal, 5)
                            .padding(.vertical, 1)
                            .background(p.accent.opacity(0.12), in: Capsule())
                    }
                    .buttonStyle(.plain)
                    .help("Open draft backup PR #\(prNum)")
                }

                Text("\(completed)/\(max(report.totalCount, checks.count))")
                    .font(.system(size: theme.pointSize(.micro), weight: .semibold, design: .monospaced))
                    .monospacedDigit()
                    .foregroundStyle(p.secondaryText)

                if !isRunning && report.failedCount == 0 {
                    Button {
                        withAnimation(reduceMotion ? nil : .easeOut(duration: 0.18)) {
                            expanded.toggle()
                        }
                    } label: {
                        Image(systemName: showChecklist ? "chevron.up" : "chevron.down")
                            .font(.system(size: 10, weight: .semibold))
                            .foregroundStyle(p.tertiaryText)
                    }
                    .buttonStyle(.plain)
                }
            }

            PRGateAnimatedProgressBar(
                passed: report.passedCount,
                failed: report.failedCount,
                skipped: report.skippedCount,
                total: max(report.totalCount, checks.count),
                running: shouldAnimate,
                accent: accent
            )

            if report.configModified == true {
                PRGateConfigModifiedBanner()
            }

            if let note = PRGateConfigDisplay.skippedGatesNote(for: report) {
                PRGateSkippedBanner(note: note)
            }

            if showChecklist && !checks.isEmpty {
                PRGateChecklistContentView(
                    checks: checks,
                    animateRunning: shouldAnimate,
                    now: now,
                    defaultExpandedFailedCount: report.failedCount,
                    expandedFailureIds: $expandedFailureIds
                )
            }
        }
        .padding(9)
        .background(accent.opacity(theme.mode == .dark ? 0.08 : 0.05), in: RoundedRectangle(cornerRadius: 8))
        .overlay(
            RoundedRectangle(cornerRadius: 8)
                .stroke(accent.opacity(0.28), lineWidth: 1)
        )
    }

    private var summaryHeadline: String {
        if isRunning {
            let activeChecks = checks.filter { $0.status == .running }
            if activeChecks.count > 1 {
                return "Running \(activeChecks.count) quality gates in parallel…"
            }
            if let active = activeChecks.first {
                if let prog = active.progressLabel, !prog.isEmpty {
                    return "Running \(active.name) · \(prog)"
                }
                return "Running \(active.name)…"
            }
            return "Verifying PR quality gates…"
        }
        if report.failedCount > 0 {
            return "\(report.failedCount) of \(max(report.totalCount, checks.count)) quality gate\(report.failedCount == 1 ? "" : "s") failed"
        }
        if report.gatesSkipped == true {
            return "Quality gates skipped at your request"
        }
        if allTier2Reused {
            if let ms = report.durationMs, ms > 0 {
                return "\(report.passedCount)/\(max(report.totalCount, checks.count)) gates passed · reused (\(formatGateDuration(ms)))"
            }
            return "\(report.passedCount)/\(max(report.totalCount, checks.count)) gates passed · reused"
        }
        if let ms = report.durationMs, ms > 0 {
            return "All \(report.passedCount) quality gate\(report.passedCount == 1 ? "" : "s") passed · \(formatGateDuration(ms))"
        }
        return "All \(report.passedCount) quality gate\(report.passedCount == 1 ? "" : "s") passed"
    }

    private func receiptAccent(p: NativePalette) -> Color {
        if report.failedCount > 0 {
            return theme.swiftUIColor("pill-blocked-fg", fallback: .red)
        }
        if isRunning {
            let live = checks.filter { $0.status == .running }.compactMap { $0.liveness(now: now) }
            if let freshest = live.min(by: { $0.secondsAgo < $1.secondsAgo }) {
                if freshest.isStuck {
                    return theme.swiftUIColor("pill-blocked-fg", fallback: .red)
                }
                if freshest.isQuiet {
                    return theme.swiftUIColor("state-human", fallback: .orange)
                }
            }
            return p.accent
        }
        return theme.swiftUIColor("state-done", fallback: .green)
    }
}

// MARK: - Two-Stage Gate Pipeline (Self-check → Staging → Push)

/// The push card's gates when the turn ran `run_pr_gates` first: a stage row,
/// a per-gate grid comparing self-check and staging, and live detail only for
/// gates still running or failed, so a reused result never reads as a re-run.
private struct PRGatePipelineView: View {
    @Environment(\.vesperTheme) private var theme

    let pipeline: PRGatePipeline
    let report: API.PRGateReport
    let checks: [ChatPRGateCheck]
    let animateRunning: Bool
    let now: Date
    @Binding var expandedFailureIds: Set<String>
    var onOpenDraftPR: ((String) -> Void)? = nil

    var body: some View {
        let p = theme.palette
        let attention = checks.filter { $0.status == .running || $0.status == .failed }

        VStack(alignment: .leading, spacing: 9) {
            HStack(alignment: .top, spacing: 4) {
                ForEach(Array(pipeline.stages.enumerated()), id: \.element.id) { index, stage in
                    if index > 0 {
                        Image(systemName: "chevron.right")
                            .font(.system(size: 9, weight: .semibold))
                            .foregroundStyle(p.tertiaryText)
                            .padding(.top, 14)
                    }
                    PRGatePipelineStageView(stage: stage, animate: animateRunning)
                }
            }

            if let prNum = report.draftPrNumber, prNum > 0, let prUrl = report.draftPrUrl, !prUrl.isEmpty {
                Button {
                    onOpenDraftPR?(prUrl)
                } label: {
                    Text("Draft PR #\(prNum)")
                        .font(.system(size: theme.pointSize(.micro), weight: .medium))
                        .foregroundStyle(p.accent)
                        .padding(.horizontal, 5)
                        .padding(.vertical, 1)
                        .background(p.accent.opacity(0.12), in: Capsule())
                }
                .buttonStyle(.plain)
                .help("Open draft backup PR #\(prNum)")
            }

            if report.configModified == true {
                PRGateConfigModifiedBanner()
            }

            if let note = PRGateConfigDisplay.skippedGatesNote(for: report) {
                PRGateSkippedBanner(note: note)
            }

            PRGatePipelineGridView(rows: pipeline.rows)

            if !attention.isEmpty {
                PRGateChecklistContentView(
                    checks: attention,
                    animateRunning: animateRunning,
                    now: now,
                    defaultExpandedFailedCount: report.failedCount,
                    expandedFailureIds: $expandedFailureIds
                )
            }

            if pipeline.missReason == nil && pipeline.rows.contains(where: { $0.staging.reused }) {
                Text("Staging always re-runs the fast checks; it reuses slow ones only on the exact commit run_pr_gates verified.")
                    .font(.system(size: theme.pointSize(.micro)))
                    .foregroundStyle(p.tertiaryText)
                    .fixedSize(horizontal: false, vertical: true)
            }
        }
    }
}

private struct PRGatePipelineStageView: View {
    @Environment(\.vesperTheme) private var theme

    let stage: PRGatePipeline.Stage
    let animate: Bool

    var body: some View {
        let p = theme.palette
        let color = pipelineToneColor(stage.tone, theme: theme)

        VStack(alignment: .leading, spacing: 3) {
            HStack(spacing: 5) {
                if stage.tone == .running && animate {
                    ChatPulsingStatusDot(color: color, size: 6, active: true)
                        .frame(width: 12, height: 12)
                } else {
                    Image(systemName: pipelineToneIcon(stage.tone))
                        .font(.system(size: 11, weight: .semibold))
                        .foregroundStyle(color)
                }
                Text(stage.title)
                    .font(.system(size: theme.pointSize(.small), weight: .semibold))
                    .foregroundStyle(p.text)
                    .lineLimit(1)
            }
            Text(stage.detail)
                .font(.system(size: theme.pointSize(.micro)))
                .foregroundStyle(p.secondaryText)
                .lineLimit(2)
                .fixedSize(horizontal: false, vertical: true)
        }
        .padding(.horizontal, 8)
        .padding(.vertical, 6)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(color.opacity(stage.tone == .pending ? 0.05 : 0.10), in: RoundedRectangle(cornerRadius: 7))
        .overlay(
            RoundedRectangle(cornerRadius: 7)
                .stroke(color.opacity(0.28), lineWidth: 1)
        )
        .help(stage.detail)
    }
}

private struct PRGatePipelineGridView: View {
    @Environment(\.vesperTheme) private var theme

    let rows: [PRGatePipeline.Row]

    var body: some View {
        let p = theme.palette
        Grid(alignment: .leading, horizontalSpacing: 12, verticalSpacing: 4) {
            GridRow {
                header("GATE")
                header("SELF-CHECK")
                header("STAGING")
            }
            Divider()
                .gridCellUnsizedAxes(.horizontal)
            ForEach(rows) { row in
                GridRow {
                    Text(row.name)
                        .font(.system(size: theme.pointSize(.small)))
                        .foregroundStyle(p.text)
                        .lineLimit(1)
                        .frame(maxWidth: .infinity, alignment: .leading)
                    if let cell = row.selfCheck {
                        cellView(cell)
                    } else {
                        Text("—")
                            .font(.system(size: theme.pointSize(.micro)))
                            .foregroundStyle(p.tertiaryText)
                            .help("run_pr_gates didn't evaluate this gate")
                    }
                    cellView(row.staging)
                }
            }
        }
    }

    private func header(_ title: String) -> some View {
        Text(title)
            .font(.system(size: theme.pointSize(.micro), weight: .bold))
            .tracking(0.6)
            .foregroundStyle(theme.palette.tertiaryText)
    }

    private func cellView(_ cell: PRGatePipeline.Cell) -> some View {
        let tone: PRGatePipeline.Tone = cell.reused ? .running : pipelineTone(for: cell.status)
        let color = pipelineToneColor(tone, theme: theme)
        return HStack(spacing: 4) {
            Image(systemName: cell.reused ? "arrow.triangle.2.circlepath.circle.fill" : pipelineToneIcon(tone))
                .font(.system(size: 10.5, weight: .semibold))
                .foregroundStyle(color)
            Text(cell.label)
                .font(.system(size: theme.pointSize(.micro), design: cell.reused ? .default : .monospaced))
                .foregroundStyle(cell.reused ? color : theme.palette.secondaryText)
                .lineLimit(1)
        }
        .help(cell.reused ? "Verified on this exact commit by run_pr_gates and reused" : cell.label)
    }
}

/// One line on the run card for a finished self-check once staging has taken
/// over on the push card, so the turn shows a single gates panel per push.
struct ChatPRGatesSelfCheckLineView: View {
    @Environment(\.vesperTheme) private var theme

    let state: ChatPRGateLiveState

    var body: some View {
        let p = theme.palette
        let failed = state.failedCount > 0
        let tone: PRGatePipeline.Tone = failed ? .failed : .passed
        let color = pipelineToneColor(tone, theme: theme)

        HStack(spacing: 7) {
            Image(systemName: pipelineToneIcon(tone))
                .font(.system(size: 12, weight: .semibold))
                .foregroundStyle(color)
            Text(failed ? "Self-check: \(state.failedCount) failed" : "Self-check passed")
                .font(.system(size: theme.pointSize(.small), weight: .semibold))
                .foregroundStyle(p.text)
                .lineLimit(1)
            Text(detail)
                .font(.system(size: theme.pointSize(.micro), design: .monospaced))
                .foregroundStyle(p.secondaryText)
                .lineLimit(1)
                .truncationMode(.middle)
            Spacer(minLength: 6)
            Text("See push card ↓")
                .font(.system(size: theme.pointSize(.micro), weight: .medium))
                .foregroundStyle(p.accent)
        }
        .help("Staging confirms these results on the push card below")
    }

    private var detail: String {
        var parts = ["run_pr_gates", "\(state.passedCount)/\(max(state.totalCount, state.checks.count))"]
        if let ms = state.durationMs, ms > 0 { parts.append(PRGatePipeline.duration(ms)) }
        var out = parts.joined(separator: " · ")
        if let sha = PRGatePipeline.shortSHA(state.headSHA) { out += " on \(sha)" }
        return out
    }
}

private func pipelineTone(for status: ChatPRGateCheckStatus) -> PRGatePipeline.Tone {
    switch status {
    case .passed: return .passed
    case .failed: return .failed
    case .running: return .running
    case .pending, .skipped: return .pending
    }
}

private func pipelineToneIcon(_ tone: PRGatePipeline.Tone) -> String {
    switch tone {
    case .passed: return "checkmark.circle.fill"
    case .failed: return "xmark.circle.fill"
    case .warning: return "exclamationmark.circle.fill"
    case .running: return "circle.dotted"
    case .pending: return "clock"
    }
}

private func pipelineToneColor(_ tone: PRGatePipeline.Tone, theme: ThemeTokens) -> Color {
    switch tone {
    case .passed: return theme.swiftUIColor("state-done", fallback: .green)
    case .failed: return theme.swiftUIColor("pill-blocked-fg", fallback: .red)
    case .warning: return theme.swiftUIColor("state-human", fallback: .orange)
    case .running: return theme.palette.accent
    case .pending: return theme.palette.secondaryText
    }
}

// MARK: - PR Gate Settings Proposal Card

struct ChatPRGateProposalCardView: View {
    @Environment(NativeScreenContext.self) private var context
    @Environment(\.vesperTheme) private var theme

    let chatId: String
    let proposal: API.PRGateProposal
    @State private var busy = false
    @State private var errorMessage: String?
    @State private var showRepoRules: Bool

    init(chatId: String, proposal: API.PRGateProposal) {
        self.chatId = chatId
        self.proposal = proposal
        // Expand proposed shell commands & regex rules by default while pending
        // so the person inspects what will execute before clicking Apply.
        self._showRepoRules = State(initialValue: proposal.state == .pending)
    }

    var body: some View {
        let p = theme.palette
        let badge = ChatCardDisplay.stateBadge(for: proposal.state.rawValue)

        VStack(alignment: .leading, spacing: 8) {
            HStack(spacing: 8) {
                Image(systemName: "checkmark.shield.fill")
                    .font(.system(size: 16, weight: .semibold))
                    .foregroundStyle(p.accent)
                VStack(alignment: .leading, spacing: 2) {
                    Text(cardTitle)
                        .font(.system(size: theme.pointSize(.body), weight: .semibold))
                        .foregroundStyle(p.text)
                    if !proposal.summary.isEmpty {
                        Text(proposal.summary)
                            .font(.system(size: theme.pointSize(.small)))
                            .foregroundStyle(p.secondaryText)
                    }
                }
                Spacer(minLength: 8)
                TonePill(label: badge.label, tone: badge.tone.pillTone)
            }

            if let gates = proposal.proposedPrGates {
                let enabledChips = enabledGateLabels(gates)
                VStack(alignment: .leading, spacing: 5) {
                    HStack(spacing: 6) {
                        if let target = proposal.targetPersona {
                            Text("Persona: \(target.name)")
                                .font(.system(size: theme.pointSize(.micro), weight: .semibold))
                                .foregroundStyle(p.secondaryText)
                        }
                        if let preset = gates.preset {
                            Text("Preset: \(preset.rawValue.capitalized)")
                                .font(.system(size: theme.pointSize(.micro), weight: .semibold))
                                .foregroundStyle(p.accent)
                                .padding(.horizontal, 6)
                                .padding(.vertical, 1.5)
                                .background(p.accent.opacity(0.14), in: Capsule())
                        }
                        if gates.diffBudget == true {
                            let maxL = gates.maxChangedLines ?? 600
                            let maxF = gates.maxChangedFiles ?? 15
                            Text("≤ \(maxL) lines · ≤ \(maxF) files")
                                .font(.system(size: theme.pointSize(.micro), design: .monospaced))
                                .foregroundStyle(p.tertiaryText)
                        }
                    }
                    if enabledChips.isEmpty {
                        Text("All PR quality gates turned off")
                            .font(.system(size: theme.pointSize(.small)))
                            .foregroundStyle(p.tertiaryText)
                    } else {
                        FlowChipWrap(labels: enabledChips)
                    }
                    if gates.prContract == true, let sections = gates.requiredSections, !sections.isEmpty {
                        Text("Sections: \(sections.joined(separator: ", ")) · Title ≤ \(gates.maxTitleLength ?? 72) chars")
                            .font(.system(size: theme.pointSize(.micro), design: .monospaced))
                            .foregroundStyle(p.tertiaryText)
                    }
                    if !enabledChips.isEmpty {
                        let autoRem = gates.autoRemediate ?? true
                        let cap = gates.maxRemediationAttempts ?? PRGateConfigDisplay.defaultMaxRemediationAttempts
                        Text(autoRem ? "Auto-remediation: up to \(cap) attempt\(cap == 1 ? "" : "s")" : "Auto-remediation: off")
                            .font(.system(size: theme.pointSize(.micro), design: .monospaced))
                            .foregroundStyle(p.tertiaryText)
                    }
                }
                .padding(8)
                .frame(maxWidth: .infinity, alignment: .leading)
                .background(p.background, in: RoundedRectangle(cornerRadius: 7))
            }

            if let repo = proposal.repository, !repo.isEmpty,
               proposal.proposedRepoConfig != nil || proposal.proposedGateStorage != nil {
                VStack(alignment: .leading, spacing: 5) {
                    HStack(spacing: 6) {
                        Text(repoSectionLabel)
                            .font(.system(size: theme.pointSize(.micro), weight: .semibold, design: .monospaced))
                            .foregroundStyle(p.secondaryText)
                            .lineLimit(1)
                            .truncationMode(.middle)
                        if let storage = proposal.proposedGateStorage {
                            Text(storageLabel(storage))
                                .font(.system(size: theme.pointSize(.micro), weight: .semibold))
                                .foregroundStyle(p.accent)
                                .padding(.horizontal, 6)
                                .padding(.vertical, 1.5)
                                .background(p.accent.opacity(0.14), in: Capsule())
                        }
                        Spacer(minLength: 4)
                        if let cfg = proposal.proposedRepoConfig, PRGateConfigDisplay.hasInspectableRules(cfg) {
                            Button(showRepoRules ? "Hide rules" : "Inspect rules") {
                                showRepoRules.toggle()
                            }
                            .buttonStyle(.plain)
                            .font(.system(size: theme.pointSize(.micro), weight: .medium))
                            .foregroundStyle(p.accent)
                        }
                    }
                    if let cfg = proposal.proposedRepoConfig {
                        let counts = repoConfigHighlights(cfg)
                        if !counts.isEmpty {
                            Text(counts.joined(separator: " · "))
                                .font(.system(size: theme.pointSize(.small)))
                                .foregroundStyle(p.tertiaryText)
                        }
                        if showRepoRules && PRGateConfigDisplay.hasInspectableRules(cfg) {
                            PRGateRepoConfigRulesView(config: cfg)
                        }
                    }
                }
                .padding(8)
                .frame(maxWidth: .infinity, alignment: .leading)
                .background(p.background, in: RoundedRectangle(cornerRadius: 7))
            }

            if proposal.state == .pending {
                HStack(spacing: 8) {
                    Button("Apply settings") { decide(.approve) }
                        .buttonStyle(.vesper(.approve))
                        .disabled(busy)
                    Button("Decline") { decide(.decline) }
                        .buttonStyle(.vesper(.danger))
                        .disabled(busy)
                }
            }

            if let errorMessage {
                Text(errorMessage)
                    .font(.system(size: theme.pointSize(.small)))
                    .foregroundStyle(theme.swiftUIColor("pill-blocked-fg", fallback: .red))
            }
        }
        .padding(12)
        .background(theme.swiftUIColor("surface-sunken", fallback: p.surface), in: RoundedRectangle(cornerRadius: 10))
        .overlay(RoundedRectangle(cornerRadius: 10).stroke(p.border))
    }

    private var cardTitle: String {
        if let target = proposal.targetPersona, let repo = proposal.repository, !repo.isEmpty {
            return "PR Quality Gates for \(target.name) & repo"
        }
        if let target = proposal.targetPersona {
            return "PR Quality Gates for \(target.name)"
        }
        if proposal.proposedGateStorage == .`internal` {
            return "Internal Repository PR Gates"
        }
        if proposal.proposedGateStorage != nil && proposal.proposedRepoConfig == nil {
            return "Repository PR Gate Storage"
        }
        return "Repository PR Gate Overrides"
    }

    private var repoSectionLabel: String {
        let repo = proposal.repository ?? ""
        switch proposal.proposedGateStorage {
        case .`internal`:
            return "Repository: \(repo)"
        case .repo:
            return "Repository: \(repo)"
        default:
            return "Repository override: \(repo)"
        }
    }

    private func storageLabel(_ storage: API.RepositoryGateStorage) -> String {
        switch storage {
        case .`internal`:
            return "Internal in Vesper (no repo files)"
        case .repo:
            return "In-repo (.vesper/gates.yaml)"
        default:
            return "Ask first"
        }
    }

    private func decide(_ decision: API.DecidePRGateProposalBody.Decision) {
        guard !busy else { return }
        busy = true
        errorMessage = nil
        Task {
            do {
                _ = try await context.store.mutate(
                    API.decidePRGateProposal(
                        id: chatId,
                        proposalId: proposal.id,
                        body: API.DecidePRGateProposalBody(decision: decision)
                    ),
                    invalidating: QueryInvalidation(resources: ["chats", "personas", "repositories", "repository-push-policies"])
                )
            } catch {
                errorMessage = (error as? APIError)?.userMessage ?? error.localizedDescription
            }
            busy = false
        }
    }

    private func enabledGateLabels(_ g: API.PersonaPRGates) -> [String] {
        var out: [String] = []
        if g.prContract == true { out.append("PR contract") }
        if g.cleanWorktree == true { out.append("Clean worktree") }
        if g.diffBudget == true { out.append("Diff budget") }
        if g.testPaired == true { out.append("Test-paired") }
        if g.noSecretsAndPatterns == true { out.append("Secrets & patterns") }
        if g.build == true { out.append("Build") }
        if g.lint == true { out.append("Lint") }
        if g.tests == true { out.append("Tests") }
        if g.codegenSync == true { out.append("Codegen sync") }
        if g.noUnwiredExports == true { out.append("No unwired exports") }
        return out
    }

    private func repoConfigHighlights(_ cfg: API.RepositoryGateConfig) -> [String] {
        var parts: [String] = []
        if let n = cfg.commands?.build?.count, n > 0 { parts.append("\(n) build cmd\(n == 1 ? "" : "s")") }
        if let n = cfg.commands?.lint?.count, n > 0 { parts.append("\(n) lint cmd\(n == 1 ? "" : "s")") }
        if let n = cfg.commands?.tests?.count, n > 0 { parts.append("\(n) test cmd\(n == 1 ? "" : "s")") }
        if let n = cfg.commands?.codegen?.count, n > 0 { parts.append("\(n) codegen cmd\(n == 1 ? "" : "s")") }
        if let n = cfg.forbiddenPatterns?.count, n > 0 { parts.append("\(n) forbidden pattern\(n == 1 ? "" : "s")") }
        return parts
    }
}

/// Read-only inspector showing exact shell commands, regex rules, and globs
/// inside a repository PR gate config (shared by chat proposal cards & Settings).
struct PRGateRepoConfigRulesView: View {
    @Environment(\.vesperTheme) private var theme
    let config: API.RepositoryGateConfig

    var body: some View {
        let p = theme.palette
        let micro = theme.pointSize(.micro)
        let codeFont = Font.system(size: max(10, micro), design: .monospaced)
        let metaFont = Font.system(size: max(9.5, micro - 0.5), design: .monospaced)
        VStack(alignment: .leading, spacing: 5) {
            ForEach(PRGateConfigDisplay.commandRows(for: config)) { cmd in
                VStack(alignment: .leading, spacing: 1.5) {
                    HStack(spacing: 5) {
                        Text(cmd.category).font(.system(size: micro, weight: .semibold)).foregroundStyle(p.accent)
                        Text(cmd.name).font(.system(size: micro, weight: .medium)).foregroundStyle(p.text)
                        if let dir = cmd.dir { Text("in \(dir)").font(metaFont).foregroundStyle(p.tertiaryText) }
                    }
                    Text(cmd.run).font(codeFont).foregroundStyle(p.secondaryText).textSelection(.enabled)
                    if !cmd.whenChanged.isEmpty {
                        Text("when_changed: \(cmd.whenChanged.joined(separator: ", "))").font(metaFont).foregroundStyle(p.tertiaryText)
                    }
                }
            }
            ForEach(PRGateConfigDisplay.patternRows(for: config)) { rule in
                VStack(alignment: .leading, spacing: 1.5) {
                    HStack(spacing: 5) {
                        Text("Pattern").font(.system(size: micro, weight: .semibold))
                            .foregroundStyle(theme.swiftUIColor("state-human", fallback: .orange))
                        Text(rule.name).font(.system(size: micro, weight: .medium)).foregroundStyle(p.text)
                    }
                    Text(rule.pattern).font(codeFont).foregroundStyle(p.secondaryText).textSelection(.enabled)
                    if !rule.paths.isEmpty {
                        Text("paths: \(rule.paths.joined(separator: ", "))").font(metaFont).foregroundStyle(p.tertiaryText)
                    }
                }
            }
            if let g = config.testGlobs, !g.isEmpty { Text("test_globs: \(g.joined(separator: ", "))").font(metaFont).foregroundStyle(p.tertiaryText) }
            if let g = config.ignoreGlobs, !g.isEmpty { Text("ignore_globs: \(g.joined(separator: ", "))").font(metaFont).foregroundStyle(p.tertiaryText) }
        }
        .padding(7)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(theme.swiftUIColor("surface-sunken", fallback: p.surface), in: RoundedRectangle(cornerRadius: 6))
        .overlay(RoundedRectangle(cornerRadius: 6).stroke(p.border.opacity(0.75)))
    }
}

// MARK: - Shared Animated Subcomponents

private struct PRGateAnimatedProgressBar: View {
    @Environment(\.vesperTheme) private var theme

    let passed: Int
    let failed: Int
    let skipped: Int
    let total: Int
    let running: Bool
    let accent: Color

    @State private var shimmerPhase: CGFloat = -0.35

    var body: some View {
        let p = theme.palette
        let denom = max(1, total)
        let passFrac = CGFloat(passed) / CGFloat(denom)
        let failFrac = CGFloat(failed) / CGFloat(denom)
        let skipFrac = CGFloat(skipped) / CGFloat(denom)

        GeometryReader { geo in
            let w = geo.size.width
            ZStack(alignment: .leading) {
                Capsule()
                    .fill(theme.swiftUIColor("border-subtle", fallback: p.border).opacity(0.65))

                HStack(spacing: 1) {
                    if passed > 0 {
                        Rectangle()
                            .fill(theme.swiftUIColor("state-done", fallback: .green))
                            .frame(width: max(3, w * passFrac))
                    }
                    if failed > 0 {
                        Rectangle()
                            .fill(theme.swiftUIColor("pill-blocked-fg", fallback: .red))
                            .frame(width: max(3, w * failFrac))
                    }
                    if skipped > 0 {
                        Rectangle()
                            .fill(p.tertiaryText.opacity(0.45))
                            .frame(width: max(3, w * skipFrac))
                    }
                }
                .clipShape(Capsule())

                if running {
                    LinearGradient(
                        colors: [.clear, accent.opacity(0.55), .clear],
                        startPoint: .leading,
                        endPoint: .trailing
                    )
                    .frame(width: max(48, w * 0.32))
                    .offset(x: shimmerPhase * w)
                    .clipShape(Capsule())
                }
            }
        }
        .frame(height: 5)
        .clipShape(Capsule())
        .onAppear {
            if running { startShimmer() }
        }
        .onChange(of: running) { _, active in
            if active {
                startShimmer()
            } else {
                shimmerPhase = -0.35
            }
        }
    }

    private func startShimmer() {
        shimmerPhase = -0.35
        withAnimation(.linear(duration: 1.35).repeatForever(autoreverses: false)) {
            shimmerPhase = 1.15
        }
    }
}

private struct PRGateConfigModifiedBanner: View {
    @Environment(\.vesperTheme) private var theme

    var body: some View {
        let warn = theme.swiftUIColor("state-human", fallback: .orange)
        HStack(spacing: 6) {
            Image(systemName: "exclamationmark.triangle.fill")
                .font(.system(size: 11, weight: .semibold))
            Text("Modifies .vesper/gates.yaml — verified against base branch rules; auto-push blocked.")
                .font(.system(size: theme.pointSize(.micro), weight: .medium))
                .fixedSize(horizontal: false, vertical: true)
        }
        .foregroundStyle(warn)
        .padding(.horizontal, 8)
        .padding(.vertical, 5)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(warn.opacity(0.12), in: RoundedRectangle(cornerRadius: 6))
    }
}

private struct PRGateSkippedBanner: View {
    let note: String
    @Environment(\.vesperTheme) private var theme

    var body: some View {
        let warn = theme.swiftUIColor("state-human", fallback: .orange)
        HStack(spacing: 6) {
            Image(systemName: "forward.fill")
                .font(.system(size: 11, weight: .semibold))
            Text(note)
                .font(.system(size: theme.pointSize(.micro), weight: .medium))
                .fixedSize(horizontal: false, vertical: true)
        }
        .foregroundStyle(warn)
        .padding(.horizontal, 8)
        .padding(.vertical, 5)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(warn.opacity(0.12), in: RoundedRectangle(cornerRadius: 6))
    }
}

/// Shared checklist layout for both mid-turn `ChatPRGatesWorkingSectionView` and
/// post-turn `ChatPRGatesReceiptView`: groups passed Tier 1 gates into compact pills,
/// renders any actively running check as an expanded streaming card (progress pill,
/// live heartbeat, sub-command pills, peekable tail), and displays sub-command timing
/// breakdowns + reused pills on completed Tier 2 checks.
private struct PRGateChecklistContentView: View {
    let checks: [ChatPRGateCheck]
    let animateRunning: Bool
    let now: Date
    let defaultExpandedFailedCount: Int
    @Binding var expandedFailureIds: Set<String>
    var onInspectLogs: (() -> Void)? = nil
    var onCancelTurn: (() -> Void)? = nil

    var body: some View {
        let passedTier1 = checks.filter { $0.tier == 1 && $0.status == .passed }
        let useCompactTier1 = passedTier1.count >= 2
        let compactIds = useCompactTier1 ? Set(passedTier1.map(\.id)) : Set<String>()
        let remaining = checks.filter { !compactIds.contains($0.id) }

        VStack(alignment: .leading, spacing: 5) {
            if useCompactTier1 {
                PRGatePassedTier1ChipsView(checks: passedTier1)
            }
            ForEach(remaining) { check in
                if check.status == .running {
                    PRGateActiveCheckCardView(
                        check: check,
                        animateRunning: animateRunning,
                        now: now,
                        onInspectLogs: onInspectLogs,
                        onCancelTurn: onCancelTurn
                    )
                } else {
                    let defaultExpanded = check.status == .failed && defaultExpandedFailedCount > 0 && defaultExpandedFailedCount <= 2
                    let expandedRow = defaultExpanded ? !expandedFailureIds.contains(check.id) : expandedFailureIds.contains(check.id)
                    PRGateCheckRowView(
                        check: check,
                        animateRunning: animateRunning,
                        isExpanded: expandedRow,
                        onToggleExpand: {
                            if expandedFailureIds.contains(check.id) {
                                expandedFailureIds.remove(check.id)
                            } else {
                                expandedFailureIds.insert(check.id)
                            }
                        }
                    )
                }
            }
        }
    }
}

private struct PRGatePassedTier1ChipsView: View {
    @Environment(\.vesperTheme) private var theme
    let checks: [ChatPRGateCheck]

    private func shortLabel(_ check: ChatPRGateCheck) -> String {
        switch check.id {
        case "pr_contract": "PR contract"
        case "clean_worktree": "Clean worktree"
        case "diff_budget": "Diff budget"
        case "test_paired": "Test-paired"
        case "no_secrets_and_patterns": "No secrets"
        default: check.name
        }
    }

    var body: some View {
        let p = theme.palette
        let done = theme.swiftUIColor("state-done", fallback: .green)
        LazyVGrid(
            columns: [GridItem(.adaptive(minimum: 112), spacing: 5, alignment: .leading)],
            alignment: .leading,
            spacing: 5
        ) {
            ForEach(checks) { check in
                HStack(spacing: 4) {
                    Image(systemName: "checkmark.circle.fill")
                        .font(.system(size: 10, weight: .semibold))
                        .foregroundStyle(done)
                    Text(shortLabel(check))
                        .font(.system(size: theme.pointSize(.micro), weight: .medium))
                        .foregroundStyle(p.secondaryText)
                        .lineLimit(1)
                }
                .padding(.horizontal, 7)
                .padding(.vertical, 3)
                .background(done.opacity(theme.mode == .dark ? 0.11 : 0.08), in: Capsule())
                .overlay(Capsule().stroke(done.opacity(0.22), lineWidth: 0.75))
                .help(check.summary ?? check.name)
            }
        }
    }
}

/// Live heartbeat badge shared by active gate cards and general long-running turns.
struct ChatLivenessHeartbeatBadgeView: View {
    @Environment(\.vesperTheme) private var theme
    let liveness: ChatGateLiveness
    var animate: Bool = true

    var body: some View {
        let toneColor: Color = {
            switch liveness {
            case .active: return theme.swiftUIColor("state-done", fallback: .green)
            case .quietAmber: return theme.swiftUIColor("state-human", fallback: .orange)
            case .stuckRed: return theme.swiftUIColor("pill-blocked-fg", fallback: .red)
            }
        }()

        HStack(spacing: 4) {
            if case .stuckRed = liveness {
                Image(systemName: "exclamationmark.triangle.fill")
                    .font(.system(size: 9, weight: .bold))
                    .foregroundStyle(toneColor)
            } else if case .active = liveness, animate {
                ChatPulsingStatusDot(color: toneColor, size: 5, active: true)
            } else {
                Circle()
                    .fill(toneColor)
                    .frame(width: 5, height: 5)
            }
            Text(liveness.badgeLabel)
                .font(.system(size: theme.pointSize(.micro), weight: .semibold, design: .monospaced))
                .monospacedDigit()
                .foregroundStyle(toneColor)
                .lineLimit(1)
        }
        .padding(.horizontal, 6.5)
        .padding(.vertical, 2)
        .background(toneColor.opacity(theme.mode == .dark ? 0.14 : 0.10), in: Capsule())
        .overlay(Capsule().stroke(toneColor.opacity(0.32), lineWidth: 0.75))
    }
}

private struct PRGateActiveCheckCardView: View {
    @Environment(\.vesperTheme) private var theme

    let check: ChatPRGateCheck
    let animateRunning: Bool
    let now: Date
    var onInspectLogs: (() -> Void)? = nil
    var onCancelTurn: (() -> Void)? = nil

    @State private var spin = false
    @State private var showFullTail = false

    var body: some View {
        let p = theme.palette
        let liveness = check.liveness(now: now)
        let cardAccent: Color = {
            if let liveness {
                if liveness.isStuck { return theme.swiftUIColor("pill-blocked-fg", fallback: .red) }
                if liveness.isQuiet { return theme.swiftUIColor("state-human", fallback: .orange) }
            }
            return p.accent
        }()
        let liveMs = check.liveDurationMs(now: now)

        VStack(alignment: .leading, spacing: 6) {
            // Header row: status icon, gate name, parsed progress pill, heartbeat badge, elapsed timer
            HStack(alignment: .center, spacing: 6) {
                Image(systemName: "arrow.triangle.2.circlepath")
                    .font(.system(size: 11, weight: .semibold))
                    .foregroundStyle(cardAccent)
                    .rotationEffect(.degrees(spin && animateRunning ? 360 : 0))
                    .animation(
                        animateRunning ? .linear(duration: 1.0).repeatForever(autoreverses: false) : .default,
                        value: spin
                    )
                    .onAppear { if animateRunning { spin = true } }
                    .onChange(of: animateRunning) { _, live in spin = live }
                    .frame(width: 14, height: 14)

                Text(check.name)
                    .font(.system(size: theme.pointSize(.small), weight: .semibold))
                    .foregroundStyle(p.text)
                    .lineLimit(1)

                if let prog = check.progressLabel, !prog.isEmpty {
                    Text(prog)
                        .font(.system(size: theme.pointSize(.micro), weight: .semibold, design: .monospaced))
                        .foregroundStyle(p.accent)
                        .padding(.horizontal, 6)
                        .padding(.vertical, 1.5)
                        .background(p.accent.opacity(0.14), in: RoundedRectangle(cornerRadius: 4))
                        .lineLimit(1)
                } else if let cmd = check.command, !cmd.isEmpty, check.subcommands.isEmpty {
                    Text(cmd)
                        .font(.system(size: theme.pointSize(.micro), design: .monospaced))
                        .foregroundStyle(p.secondaryText)
                        .lineLimit(1)
                        .truncationMode(.tail)
                }

                Spacer(minLength: 4)

                if let liveness {
                    ChatLivenessHeartbeatBadgeView(liveness: liveness, animate: animateRunning)
                }

                if let liveMs, liveMs >= 1000 {
                    Text(formatGateDuration(liveMs))
                        .font(.system(size: theme.pointSize(.micro), weight: .medium, design: .monospaced))
                        .monospacedDigit()
                        .foregroundStyle(p.secondaryText)
                }
            }

            // Inline sub-command pills when a gate runs multiple commands
            if !check.subcommands.isEmpty {
                PRGateSubcommandPillsRow(subcommands: check.subcommands, animateRunning: animateRunning)
            }

            // Determinate sub-progress bar + in-flight detail line
            if let done = check.progressDone, let total = check.progressTotal, total > 0 {
                let frac = min(1.0, max(0.0, CGFloat(done) / CGFloat(total)))
                VStack(alignment: .leading, spacing: 3) {
                    GeometryReader { geo in
                        ZStack(alignment: .leading) {
                            Capsule()
                                .fill(theme.swiftUIColor("border-subtle", fallback: p.border).opacity(0.65))
                            Capsule()
                                .fill(cardAccent)
                                .frame(width: max(done > 0 ? 4 : 0, geo.size.width * frac))
                        }
                    }
                    .frame(height: 4)
                    .clipShape(Capsule())

                    if let detail = check.activeDetail, !detail.isEmpty {
                        Text(detail)
                            .font(.system(size: theme.pointSize(.micro), design: .monospaced))
                            .foregroundStyle(p.tertiaryText)
                            .lineLimit(1)
                            .truncationMode(.tail)
                    }
                }
            } else if let detail = check.activeDetail, !detail.isEmpty {
                Text(detail)
                    .font(.system(size: theme.pointSize(.micro), design: .monospaced))
                    .foregroundStyle(p.tertiaryText)
                    .lineLimit(1)
                    .truncationMode(.tail)
            }

            // Quiet/stuck escalation strip matching Mockup 2
            if let liveness, liveness.isQuiet {
                HStack(spacing: 8) {
                    Text(
                        liveness.isStuck
                            ? "No output for \(ChatTurnActivity.formatSpan(ms: liveness.secondsAgo * 1000)). Check the live tail or cancel this turn."
                            : "Long compile, link, or database test suite in progress — still running."
                    )
                    .font(.system(size: theme.pointSize(.micro)))
                    .foregroundStyle(liveness.isStuck ? theme.swiftUIColor("pill-blocked-fg", fallback: .red) : theme.swiftUIColor("state-human", fallback: .orange))
                    .fixedSize(horizontal: false, vertical: true)

                    Spacer(minLength: 4)

                    if liveness.isStuck {
                        if !check.tailLines.isEmpty || onInspectLogs != nil {
                            Button("Inspect logs") {
                                if !check.tailLines.isEmpty {
                                    showFullTail = true
                                } else {
                                    onInspectLogs?()
                                }
                            }
                            .buttonStyle(.plain)
                            .font(.system(size: theme.pointSize(.micro), weight: .semibold))
                            .foregroundStyle(p.text)
                            .padding(.horizontal, 7)
                            .padding(.vertical, 3)
                            .background(theme.swiftUIColor("surface-sunken", fallback: p.surface), in: RoundedRectangle(cornerRadius: 5))
                            .overlay(RoundedRectangle(cornerRadius: 5).stroke(p.border))
                        }
                        if let onCancelTurn {
                            Button("Cancel") {
                                onCancelTurn()
                            }
                            .buttonStyle(.plain)
                            .font(.system(size: theme.pointSize(.micro), weight: .semibold))
                            .foregroundStyle(theme.swiftUIColor("pill-blocked-fg", fallback: .red))
                            .padding(.horizontal, 7)
                            .padding(.vertical, 3)
                            .background(theme.swiftUIColor("pill-blocked-fg", fallback: .red).opacity(0.14), in: RoundedRectangle(cornerRadius: 5))
                            .overlay(RoundedRectangle(cornerRadius: 5).stroke(theme.swiftUIColor("pill-blocked-fg", fallback: .red).opacity(0.38)))
                        }
                    }
                }
            }

            // Peekable 4-line monospace live tail + "Open full tail" popover
            if !check.tailLines.isEmpty {
                PRGateLiveTailWellView(
                    gateName: check.name,
                    lines: check.tailLines,
                    totalLines: max(check.tailTotalLines, check.tailLines.count),
                    showFullTail: $showFullTail
                )
            }
        }
        .padding(8)
        .background(
            cardAccent.opacity(theme.mode == .dark ? 0.10 : 0.06),
            in: RoundedRectangle(cornerRadius: 8)
        )
        .overlay(
            RoundedRectangle(cornerRadius: 8)
                .stroke(cardAccent.opacity(liveness?.isQuiet == true ? 0.45 : 0.30), lineWidth: 1)
        )
    }
}

private struct PRGateSubcommandPillsRow: View {
    @Environment(\.vesperTheme) private var theme
    let subcommands: [ChatPRGateSubcommand]
    let animateRunning: Bool

    var body: some View {
        let p = theme.palette
        let doneColor = theme.swiftUIColor("state-done", fallback: .green)
        let failColor = theme.swiftUIColor("pill-blocked-fg", fallback: .red)

        ScrollView(.horizontal, showsIndicators: false) {
            HStack(spacing: 5) {
                ForEach(subcommands) { sub in
                    let isRunning = sub.status == .running
                    let tint: Color = switch sub.status {
                    case .passed: doneColor
                    case .failed: failColor
                    case .running: p.accent
                    case .pending, .skipped: p.tertiaryText
                    }
                    HStack(spacing: 4) {
                        switch sub.status {
                        case .passed:
                            Image(systemName: "checkmark.circle.fill")
                                .font(.system(size: 9, weight: .bold))
                                .foregroundStyle(doneColor)
                        case .failed:
                            Image(systemName: "xmark.circle.fill")
                                .font(.system(size: 9, weight: .bold))
                                .foregroundStyle(failColor)
                        case .running:
                            ChatPulsingStatusDot(color: p.accent, size: 5, active: animateRunning)
                        case .pending, .skipped:
                            Image(systemName: "circle")
                                .font(.system(size: 8.5, weight: .medium))
                                .foregroundStyle(p.tertiaryText)
                        }
                        Text(sub.name)
                            .font(.system(size: theme.pointSize(.micro), weight: isRunning ? .semibold : .medium))
                            .foregroundStyle(isRunning ? p.text : p.secondaryText)
                            .lineLimit(1)
                        if let ms = sub.durationMs, ms >= 1000 {
                            Text("· \(formatGateDuration(ms))")
                                .font(.system(size: theme.pointSize(.micro), design: .monospaced))
                                .monospacedDigit()
                                .foregroundStyle(p.tertiaryText)
                        }
                    }
                    .padding(.horizontal, 6.5)
                    .padding(.vertical, 2.5)
                    .background(
                        isRunning ? tint.opacity(0.14) : theme.swiftUIColor("surface-sunken", fallback: p.surface),
                        in: Capsule()
                    )
                    .overlay(Capsule().stroke(isRunning ? tint.opacity(0.36) : p.border.opacity(0.65), lineWidth: 0.75))
                }
            }
        }
    }
}

private struct PRGateLiveTailWellView: View {
    @Environment(\.vesperTheme) private var theme
    let gateName: String
    let lines: [String]
    let totalLines: Int
    @Binding var showFullTail: Bool

    var body: some View {
        let p = theme.palette
        let preview = Array(lines.suffix(4))

        VStack(alignment: .leading, spacing: 4) {
            HStack(spacing: 6) {
                Text("LIVE TAIL")
                    .font(.system(size: max(9, theme.pointSize(.micro) - 1), weight: .semibold, design: .monospaced))
                    .foregroundStyle(p.tertiaryText)
                Spacer(minLength: 4)
                Button {
                    showFullTail = true
                } label: {
                    HStack(spacing: 3) {
                        Text("Open full tail (\(totalLines) lines)")
                        Image(systemName: "arrow.up.right")
                            .font(.system(size: 8.5, weight: .semibold))
                    }
                    .font(.system(size: theme.pointSize(.micro), weight: .medium))
                    .foregroundStyle(p.accent)
                }
                .buttonStyle(.plain)
                .popover(isPresented: $showFullTail, arrowEdge: .bottom) {
                    PRGateFullTailPopoverView(gateName: gateName, lines: lines, totalLines: totalLines)
                }
            }

            VStack(alignment: .leading, spacing: 2) {
                ForEach(Array(preview.enumerated()), id: \.offset) { idx, line in
                    Text(line)
                        .font(.system(size: max(10, theme.pointSize(.micro)), design: .monospaced))
                        .foregroundStyle(idx == preview.count - 1 ? p.text : p.secondaryText)
                        .lineLimit(1)
                        .truncationMode(.tail)
                }
            }
            .textSelection(.enabled)
        }
        .padding(.horizontal, 8)
        .padding(.vertical, 6)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(theme.swiftUIColor("surface-sunken", fallback: p.background), in: RoundedRectangle(cornerRadius: 6))
        .overlay(
            RoundedRectangle(cornerRadius: 6)
                .stroke(theme.swiftUIColor("border-subtle", fallback: p.border), lineWidth: 1)
        )
    }
}

private struct PRGateFullTailPopoverView: View {
    @Environment(\.vesperTheme) private var theme
    let gateName: String
    let lines: [String]
    let totalLines: Int
    @State private var copied = false

    var body: some View {
        let p = theme.palette
        VStack(alignment: .leading, spacing: 8) {
            HStack(spacing: 8) {
                Text("\(gateName) · Live Output")
                    .font(.system(size: theme.pointSize(.small), weight: .semibold))
                    .foregroundStyle(p.text)
                Text("showing last \(lines.count) of \(totalLines) lines")
                    .font(.system(size: theme.pointSize(.micro), design: .monospaced))
                    .foregroundStyle(p.tertiaryText)
                Spacer(minLength: 8)
                Button(copied ? "Copied" : "Copy") {
                    NSPasteboard.general.clearContents()
                    NSPasteboard.general.setString(lines.joined(separator: "\n"), forType: .string)
                    copied = true
                }
                .buttonStyle(.plain)
                .font(.system(size: theme.pointSize(.micro), weight: .medium))
                .foregroundStyle(p.accent)
            }
            Divider()
            ScrollView {
                Text(lines.joined(separator: "\n"))
                    .font(.system(size: 11, design: .monospaced))
                    .foregroundStyle(p.secondaryText)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .textSelection(.enabled)
            }
            .frame(width: 560, height: 320)
        }
        .padding(12)
        .background(theme.swiftUIColor("surface-raised", fallback: p.surface))
    }
}

private struct PRGateCheckRowView: View {
    @Environment(\.vesperTheme) private var theme

    let check: ChatPRGateCheck
    let animateRunning: Bool
    let isExpanded: Bool
    let onToggleExpand: () -> Void

    @State private var spin = false

    var body: some View {
        let p = theme.palette
        let isRunning = check.status == .running
        let hasDetail = check.detail?.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty == false
        let subBreakdown = check.compactSubcommandBreakdown

        VStack(alignment: .leading, spacing: 4) {
            HStack(alignment: .center, spacing: 7) {
                statusGlyph(p: p)
                    .frame(width: 14, height: 14)

                Text(check.name)
                    .font(.system(size: theme.pointSize(.small), weight: isRunning || check.status == .failed ? .semibold : .medium))
                    .foregroundStyle(check.status == .pending || check.status == .skipped ? p.secondaryText : p.text)
                    .lineLimit(1)

                if check.reused {
                    Text("Reused")
                        .font(.system(size: max(9, theme.pointSize(.micro) - 0.5), weight: .semibold))
                        .foregroundStyle(theme.swiftUIColor("state-done", fallback: .green))
                        .padding(.horizontal, 5)
                        .padding(.vertical, 1)
                        .background(theme.swiftUIColor("state-done", fallback: .green).opacity(0.13), in: Capsule())
                }

                if isRunning, let cmd = check.command, !cmd.isEmpty {
                    Text(cmd)
                        .font(.system(size: theme.pointSize(.micro), design: .monospaced))
                        .foregroundStyle(p.accent)
                        .lineLimit(1)
                        .truncationMode(.tail)
                        .padding(.horizontal, 5)
                        .padding(.vertical, 1)
                        .background(p.accent.opacity(0.12), in: RoundedRectangle(cornerRadius: 4))
                } else if let subBreakdown, check.status != .failed {
                    Text(subBreakdown)
                        .font(.system(size: theme.pointSize(.micro), design: .monospaced))
                        .foregroundStyle(p.tertiaryText)
                        .lineLimit(1)
                        .truncationMode(.tail)
                } else if let summary = check.summary, !summary.isEmpty {
                    Text(summary)
                        .font(.system(size: theme.pointSize(.micro)))
                        .foregroundStyle(check.status == .failed ? theme.swiftUIColor("pill-blocked-fg", fallback: .red) : p.tertiaryText)
                        .lineLimit(1)
                        .truncationMode(.tail)
                }

                Spacer(minLength: 4)

                if let ms = check.durationMs, ms > 0 {
                    Text(formatGateDuration(ms))
                        .font(.system(size: theme.pointSize(.micro), design: .monospaced))
                        .monospacedDigit()
                        .foregroundStyle(p.tertiaryText)
                }

                if hasDetail {
                    Button(isExpanded ? "Hide" : "Details") {
                        onToggleExpand()
                    }
                    .buttonStyle(.plain)
                    .font(.system(size: theme.pointSize(.micro), weight: .medium))
                    .foregroundStyle(p.accent)
                }
            }
            .padding(.horizontal, isRunning ? 6 : 2)
            .padding(.vertical, isRunning ? 4 : 2)
            .background(
                isRunning ? p.accent.opacity(theme.mode == .dark ? 0.14 : 0.08) : Color.clear,
                in: RoundedRectangle(cornerRadius: 6)
            )

            if isExpanded, let detail = check.detail, !detail.isEmpty {
                Text(detail)
                    .font(.system(size: max(10, theme.pointSize(.micro)), design: .monospaced))
                    .foregroundStyle(p.secondaryText)
                    .padding(7)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .background(theme.swiftUIColor("surface-sunken", fallback: p.background), in: RoundedRectangle(cornerRadius: 6))
                    .overlay(
                        RoundedRectangle(cornerRadius: 6)
                            .stroke(theme.swiftUIColor("border-subtle", fallback: p.border), lineWidth: 1)
                    )
                    .textSelection(.enabled)
            }
        }
    }

    @ViewBuilder
    private func statusGlyph(p: NativePalette) -> some View {
        switch check.status {
        case .passed:
            Image(systemName: "checkmark.circle.fill")
                .font(.system(size: 12, weight: .semibold))
                .foregroundStyle(theme.swiftUIColor("state-done", fallback: .green))
        case .failed:
            Image(systemName: "xmark.circle.fill")
                .font(.system(size: 12, weight: .semibold))
                .foregroundStyle(theme.swiftUIColor("pill-blocked-fg", fallback: .red))
        case .skipped:
            Image(systemName: "minus.circle")
                .font(.system(size: 12, weight: .medium))
                .foregroundStyle(p.tertiaryText)
        case .pending:
            Image(systemName: "circle.dotted")
                .font(.system(size: 11, weight: .medium))
                .foregroundStyle(p.tertiaryText.opacity(0.75))
        case .running:
            Image(systemName: "arrow.triangle.2.circlepath")
                .font(.system(size: 11, weight: .semibold))
                .foregroundStyle(p.accent)
                .rotationEffect(.degrees(spin && animateRunning ? 360 : 0))
                .animation(
                    animateRunning ? .linear(duration: 1.0).repeatForever(autoreverses: false) : .default,
                    value: spin
                )
                .onAppear {
                    if animateRunning { spin = true }
                }
                .onChange(of: animateRunning) { _, live in
                    spin = live
                }
        }
    }
}

private struct FlowChipWrap: View {
    @Environment(\.vesperTheme) private var theme
    let labels: [String]

    var body: some View {
        let p = theme.palette
        LazyVGrid(columns: [GridItem(.adaptive(minimum: 110), spacing: 5, alignment: .leading)], alignment: .leading, spacing: 5) {
            ForEach(labels, id: \.self) { label in
                HStack(spacing: 4) {
                    Image(systemName: "checkmark")
                        .font(.system(size: 9, weight: .bold))
                        .foregroundStyle(theme.swiftUIColor("state-done", fallback: .green))
                    Text(label)
                        .font(.system(size: theme.pointSize(.micro), weight: .medium))
                        .foregroundStyle(p.text)
                        .lineLimit(1)
                }
                .padding(.horizontal, 6)
                .padding(.vertical, 3)
                .background(theme.swiftUIColor("surface-sunken", fallback: p.surface), in: RoundedRectangle(cornerRadius: 5))
                .overlay(RoundedRectangle(cornerRadius: 5).stroke(p.border))
            }
        }
    }
}

private func formatGateDuration(_ ms: Int) -> String {
    if ms < 1000 { return "\(ms)ms" }
    let secs = Double(ms) / 1000.0
    if secs < 60 { return String(format: "%.1fs", secs) }
    let m = Int(secs) / 60
    let rem = Int(secs) % 60
    return "\(m)m \(rem)s"
}
