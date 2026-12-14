import AppKit
import SwiftUI
import VesperCore

// MARK: - Live Step-by-Step PR Quality Gates Card (Stage 1 Self-Check)

/// Standalone step-by-step PR gates card shown during mid-turn `run_pr_gates`
/// before `request_push` creates a push request. Shares the exact card chrome
/// and `PRGatePipelineView` layout as `ChatPushRequestCardView` so Stage 1
/// hands off seamlessly into Stage 2/3 without duplicate cards or visual jumps.
struct ChatPRGatesLivePipelineCardView: View {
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
    @State private var showSettledDetails = false
    @State private var liveNow: Date? = nil

    private var effectiveNow: Date {
        liveNow ?? now
    }

    private var shouldAnimate: Bool {
        live && state.isRunning() && AnimationPolicy.shouldAnimate(
            working: true,
            context: AppPowerState.shared.animationContext(
                reduceMotion: reduceMotion,
                windowVisible: windowVisible
            )
        )
    }

    var body: some View {
        let p = theme.palette
        let pipeline = PRGatePipeline(liveState: state)
        let accent = statusAccent(p: p, pipeline: pipeline)
        let borderTint: Color = {
            if pipeline.isInconclusive {
                return accent.opacity(0.50)
            }
            if pipeline.codeFailedCount > 0 {
                return accent.opacity(0.45)
            }
            return p.border
        }()

        VStack(alignment: .leading, spacing: 8) {
            HStack(spacing: 8) {
                ZStack {
                    RoundedRectangle(cornerRadius: 6)
                        .fill(accent.opacity(0.16))
                        .frame(width: 24, height: 24)
                    Image(systemName: headerGlyph(pipeline: pipeline))
                        .font(.system(size: 12, weight: .bold))
                        .foregroundStyle(accent)
                }

                VStack(alignment: .leading, spacing: 2) {
                    Text(headerTitle(pipeline: pipeline))
                        .font(.system(size: theme.pointSize(.body), weight: .semibold))
                        .foregroundStyle(p.text)
                        .lineLimit(1)
                    let sub = subtitleText(pipeline: pipeline)
                    if !sub.isEmpty {
                        Text(sub)
                            .font(.system(size: theme.pointSize(.small), design: .monospaced))
                            .foregroundStyle(p.secondaryText)
                            .lineLimit(1)
                            .truncationMode(.middle)
                    }
                }

                Spacer(minLength: 8)

                if state.isRunning(), let elapsed = liveElapsedMs {
                    Text(formatGateClock(elapsed))
                        .font(.system(size: theme.pointSize(.small), weight: .semibold, design: .monospaced))
                        .monospacedDigit()
                        .foregroundStyle(p.secondaryText)
                }

                let pill = statusPill(pipeline: pipeline)
                TonePill(label: pill.label, tone: pill.tone)
            }

            if let repo = state.repository, !repo.isEmpty {
                Text(repo)
                    .font(.system(size: theme.pointSize(.micro)))
                    .foregroundStyle(p.tertiaryText)
                    .lineLimit(1)
                    .truncationMode(.middle)
            }

            PRGatePipelineView(
                pipeline: pipeline,
                checks: state.checks,
                isRunning: state.isRunning(),
                passedCount: Int(state.passedCount),
                codeFailedCount: Int(pipeline.codeFailedCount),
                errorCount: Int(pipeline.errorCount),
                skippedCount: Int(state.skippedCount),
                runningCount: max(Int(state.runningCount), state.runningChecks().count),
                totalCount: max(Int(state.totalCount), state.checks.count),
                durationMs: state.durationMs.map(Int.init),
                preset: state.preset,
                configSource: state.configSource,
                configModified: state.configModified,
                draftPRNumber: state.draftPrNumber.map(Int.init),
                draftPRURL: state.draftPrUrl,
                remediationLabel: nil,
                skippedNote: nil,
                animateRunning: shouldAnimate,
                now: effectiveNow,
                expandedFailureIds: $expandedFailureIds,
                showSettledDetails: $showSettledDetails,
                onInspectLogs: onInspectLogs,
                onCancelTurn: onCancelTurn,
                onOpenDraftPR: onOpenDraftPR
            )
        }
        .padding(12)
        .background(theme.swiftUIColor("surface-sunken", fallback: p.surface), in: RoundedRectangle(cornerRadius: 10))
        .overlay(
            RoundedRectangle(cornerRadius: 10)
                .stroke(borderTint, lineWidth: 1)
        )
        // Animate structural row/stage changes only — never streamed `tailLines` appends.
        .animation(reduceMotion ? nil : .easeOut(duration: 0.20), value: state.structuralAnimationToken())
        .task(id: live && state.isRunning()) {
            guard live && state.isRunning() else {
                liveNow = nil
                return
            }
            while !Task.isCancelled {
                try? await Task.sleep(for: .seconds(1))
                guard !Task.isCancelled else { return }
                liveNow = Date()
            }
        }
    }

    private var liveElapsedMs: Int? {
        if let activeMax = state.runningChecks().compactMap({ $0.liveDurationMs(nowEpoch: effectiveNow.timeIntervalSince1970) }).max(), activeMax > 0 {
            return Int(max(state.durationMs ?? 0, activeMax))
        }
        let earliestStart = state.checks.compactMap(\.startedAt).filter { $0 > 0 }.min()
        if let earliestStart {
            let elapsed = max(0, Int(((effectiveNow.timeIntervalSince1970 - earliestStart) * 1000).rounded()))
            return max(state.durationMs.map(Int.init) ?? 0, elapsed)
        }
        return state.durationMs.map(Int.init)
    }

    private func headerGlyph(pipeline: PRGatePipeline) -> String {
        if state.isRunning() { return "checkmark.shield.fill" }
        if pipeline.isInconclusive { return "exclamationmark.triangle.fill" }
        if pipeline.codeFailedCount > 0 { return "xmark.octagon.fill" }
        return "checkmark"
    }

    private func headerTitle(pipeline: PRGatePipeline) -> String {
        if state.isRunning() {
            return "Verifying PR quality gates"
        }
        if pipeline.isInconclusive {
            let n = max(1, pipeline.errorCount)
            return "PR quality gates inconclusive (\(n) environment error\(n == 1 ? "" : "s"))"
        }
        if pipeline.codeFailedCount > 0 {
            let n = pipeline.codeFailedCount
            return "\(n) PR quality gate\(n == 1 ? "" : "s") failed"
        }
        return "PR quality gates passed"
    }

    private func subtitleText(pipeline: PRGatePipeline) -> String {
        var parts: [String] = []
        if let branch = state.branch, !branch.isEmpty {
            if let sha = ccChatPrGateShortSha(sha: state.headSha) {
                parts.append("\(branch) @ \(sha)")
            } else {
                parts.append(branch)
            }
        } else if let sha = ccChatPrGateShortSha(sha: state.headSha) {
            parts.append(sha)
        }
        if let preset = state.preset, !preset.isEmpty {
            parts.append(preset.capitalized)
        }
        if state.isRunning() && pipeline.activePoolCount > 1 {
            parts.append("\(pipeline.activePoolCount) pools active")
        }
        return parts.joined(separator: " · ")
    }

    private func statusPill(pipeline: PRGatePipeline) -> (label: String, tone: String) {
        if state.isRunning() {
            let total = max(Int(state.totalCount), state.checks.filter { !$0.isDeferredToCi() }.count)
            return ("\(state.completedCount()) / \(max(1, total)) checks", "info")
        }
        if pipeline.isInconclusive { return ("Env Inconclusive", "human") }
        if pipeline.codeFailedCount > 0 { return ("Failed", "blocked") }
        return ("Passed", "done")
    }

    private func statusAccent(p: NativePalette, pipeline: PRGatePipeline) -> Color {
        if pipeline.isInconclusive {
            return theme.swiftUIColor("state-human", fallback: .orange)
        }
        if pipeline.codeFailedCount > 0 {
            return theme.swiftUIColor("pill-blocked-fg", fallback: .red)
        }
        if let activeLiveness = state.activeLiveness(nowEpoch: effectiveNow.timeIntervalSince1970), state.isRunning() {
            if activeLiveness.isStuck() {
                return theme.swiftUIColor("pill-blocked-fg", fallback: .red)
            }
            if activeLiveness.isQuiet() {
                return theme.swiftUIColor("state-human", fallback: .orange)
            }
        }
        if state.isRunning() {
            return p.accent
        }
        return theme.swiftUIColor("state-done", fallback: .green)
    }
}

// MARK: - Push Request Verification Receipt (Live During Staging & Permanent After)

/// Renders the unified step-by-step gate pipeline inside `ChatPushRequestCardView`
/// (live while `staging`, permanent after staged or pushed).
struct ChatPRGatesReceiptView: View {
    @Environment(\.vesperTheme) private var theme
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @Environment(\.vesperWindowVisible) private var windowVisible

    let report: API.PRGateReport
    var live: Bool = false
    /// The push request's state, for the pipeline's Push stage.
    var pushState: API.PushRequest.State? = nil
    /// Optional live `run_pr_gates` state bridging Stage 1 during the brief window
    /// between `request_push` and `Runner.stage` persisting `report.selfCheck`.
    var liveSelfCheck: ChatPRGateLiveState? = nil
    var onInspectLogs: (() -> Void)? = nil
    var onOpenDraftPR: ((String) -> Void)? = nil

    @State private var expandedFailureIds: Set<String> = []
    @State private var showSettledDetails = false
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

    private var checks: [ChatPRGateCheck] {
        report.checks.map(ChatPRGateCheck.init(from:))
    }

    private var structuralToken: String {
        "\(report.status.rawValue):\(report.verdict ?? ""):\(pushState?.rawValue ?? ""):\(checks.map { $0.structuralAnimationToken() }.joined(separator: "|"))"
    }

    var body: some View {
        let pipeline = PRGatePipeline(
            report: report,
            pushState: pushState,
            liveSelfCheck: liveSelfCheck
        )
        let draftNum = (report.draftPrNumber ?? 0) > 0 ? report.draftPrNumber : liveSelfCheck?.draftPrNumber.map(Int.init)
        let draftURL = (report.draftPrUrl?.isEmpty == false) ? report.draftPrUrl : liveSelfCheck?.draftPrUrl

        PRGatePipelineView(
            pipeline: pipeline,
            checks: checks,
            isRunning: isRunning,
            passedCount: report.passedCount,
            codeFailedCount: Int(pipeline.codeFailedCount),
            errorCount: Int(pipeline.errorCount),
            skippedCount: report.skippedCount,
            runningCount: max(report.runningCount, checks.filter { $0.status == .running }.count),
            totalCount: max(report.totalCount, checks.filter { !$0.isDeferredToCi() }.count),
            durationMs: report.durationMs,
            preset: report.preset,
            configSource: report.configSource,
            configModified: report.configModified == true,
            workflowsModified: report.workflowsModified == true,
            draftPRNumber: draftNum,
            draftPRURL: draftURL,
            remediationLabel: PRGateConfigDisplay.remediationStatusLabel(for: report),
            skippedNote: PRGateConfigDisplay.skippedGatesNote(for: report),
            animateRunning: shouldAnimate,
            now: now,
            expandedFailureIds: $expandedFailureIds,
            showSettledDetails: $showSettledDetails,
            onInspectLogs: onInspectLogs,
            onOpenDraftPR: onOpenDraftPR
        )
        .animation(reduceMotion ? nil : .easeOut(duration: 0.20), value: structuralToken)
        .task(id: isRunning) {
            guard isRunning else { return }
            while !Task.isCancelled {
                try? await Task.sleep(for: .seconds(1))
                guard !Task.isCancelled else { return }
                now = Date()
            }
        }
    }
}

// MARK: - Unified Step-by-Step Gate Pipeline (Self-check → Staging → Push)

/// Unified step-by-step gate pipeline view shared by live mid-turn self-checks,
/// live staging confirmations, and settled push receipts.
private struct PRGatePipelineView: View {
    @Environment(\.vesperTheme) private var theme
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    let pipeline: PRGatePipeline
    let checks: [ChatPRGateCheck]
    let isRunning: Bool
    let passedCount: Int
    let codeFailedCount: Int
    let errorCount: Int
    let skippedCount: Int
    let runningCount: Int
    let totalCount: Int
    let durationMs: Int?
    let preset: String?
    let configSource: String?
    let configModified: Bool
    var workflowsModified = false
    let draftPRNumber: Int?
    let draftPRURL: String?
    let remediationLabel: String?
    let skippedNote: String?
    let animateRunning: Bool
    let now: Date
    @Binding var expandedFailureIds: Set<String>
    @Binding var showSettledDetails: Bool
    var onInspectLogs: (() -> Void)? = nil
    var onCancelTurn: (() -> Void)? = nil
    var onOpenDraftPR: ((String) -> Void)? = nil

    @State private var holdGreenBeforeFold = false
    @State private var showComparisonMatrix = false
    @State private var expandFastChecks = false

    private var canFoldSettled: Bool {
        !isRunning
            && !pipeline.isInconclusive
            && codeFailedCount == 0
            && errorCount == 0
            && !configModified
            && !workflowsModified
            && skippedNote == nil
            && !checks.isEmpty
    }

    private var progressAccent: Color {
        let p = theme.palette
        if pipeline.isInconclusive {
            return theme.swiftUIColor("state-human", fallback: .orange)
        }
        if codeFailedCount > 0 {
            return theme.swiftUIColor("pill-blocked-fg", fallback: .red)
        }
        if isRunning {
            let liveLiveness = checks.filter { $0.status == .running }.compactMap { $0.liveness(nowEpoch: now.timeIntervalSince1970) }
            if let freshest = liveLiveness.min(by: { $0.secondsAgo() < $1.secondsAgo() }) {
                if freshest.isStuck() {
                    return theme.swiftUIColor("pill-blocked-fg", fallback: .red)
                }
                if freshest.isQuiet() {
                    return theme.swiftUIColor("state-human", fallback: .orange)
                }
            }
            return p.accent
        }
        return theme.swiftUIColor("state-done", fallback: .green)
    }

    var body: some View {
        let p = theme.palette
        let hasDraftPR = (draftPRNumber ?? 0) > 0 && !(draftPRURL ?? "").isEmpty
        let hasMissReason = !(pipeline.missReason ?? "").isEmpty
        let hasMetaRow = hasDraftPR || remediationLabel != nil || hasMissReason

        VStack(alignment: .leading, spacing: 8) {
            if canFoldSettled && !holdGreenBeforeFold {
                PRGateSettledReceiptBarView(
                    pipeline: pipeline,
                    isExpanded: showSettledDetails,
                    onToggleExpand: {
                        withAnimation(reduceMotion ? nil : .spring(duration: 0.28, bounce: 0.0)) {
                            showSettledDetails.toggle()
                        }
                    }
                )

                if showSettledDetails {
                    VStack(alignment: .leading, spacing: 6) {
                        PRGateUnifiedLanesView(
                            pipeline: pipeline,
                            checks: checks,
                            isRunning: false,
                            animateRunning: false,
                            now: now,
                            defaultExpandedFailedCount: 0,
                            expandFastChecks: $expandFastChecks,
                            expandedFailureIds: $expandedFailureIds,
                            onInspectLogs: onInspectLogs,
                            onCancelTurn: onCancelTurn
                        )

                        if pipeline.hasSelfCheck && !pipeline.rows.isEmpty {
                            PRGatePipelineGridView(
                                rows: pipeline.rows,
                                showSelfCheckColumn: true,
                                animateRunning: false
                            )
                            .padding(8)
                            .background(theme.swiftUIColor("surface", fallback: p.surface), in: RoundedRectangle(cornerRadius: 7))
                            .overlay(RoundedRectangle(cornerRadius: 7).stroke(p.border, lineWidth: 1))
                        }
                    }
                    .transition(.opacity.combined(with: .move(edge: .top)))
                }
            } else {
                PRGateConnectedStepperRail(
                    stages: pipeline.stages,
                    animate: animateRunning
                )

                if isRunning || holdGreenBeforeFold {
                    PRGateAnimatedProgressBar(
                        passed: passedCount,
                        codeFailed: codeFailedCount,
                        errors: errorCount,
                        skipped: skippedCount,
                        runningCount: isRunning ? max(1, runningCount) : 0,
                        total: max(1, totalCount),
                        running: animateRunning,
                        accent: progressAccent
                    )
                }

                if hasMetaRow {
                    HStack(spacing: 6) {
                        if let prNum = draftPRNumber, prNum > 0, let prUrl = draftPRURL, !prUrl.isEmpty {
                            Button {
                                onOpenDraftPR?(prUrl)
                            } label: {
                                HStack(spacing: 3) {
                                    Image(systemName: "arrow.triangle.pull")
                                        .font(.system(size: 8.5, weight: .semibold))
                                    Text("Draft PR #\(prNum)")
                                        .font(.system(size: theme.pointSize(.micro), weight: .medium))
                                }
                                .foregroundStyle(p.accent)
                                .padding(.horizontal, 6)
                                .padding(.vertical, 1.5)
                                .background(p.accent.opacity(0.12), in: Capsule())
                            }
                            .buttonStyle(.plain)
                            .help("Open draft PR #\(prNum)")
                        }

                        if let remLabel = remediationLabel {
                            Text(remLabel)
                                .font(.system(size: theme.pointSize(.micro), weight: .medium))
                                .foregroundStyle(p.secondaryText)
                                .padding(.horizontal, 6)
                                .padding(.vertical, 1.5)
                                .background(p.border.opacity(0.45), in: Capsule())
                                .lineLimit(1)
                        }

                        if let miss = pipeline.missReason, !miss.isEmpty {
                            HStack(spacing: 4) {
                                Image(systemName: "arrow.clockwise")
                                    .font(.system(size: 8.5, weight: .semibold))
                                Text(miss)
                                    .font(.system(size: theme.pointSize(.micro), design: .monospaced))
                                    .lineLimit(1)
                                    .truncationMode(.middle)
                            }
                            .foregroundStyle(theme.swiftUIColor("state-human", fallback: .orange))
                        }

                        Spacer(minLength: 4)
                    }
                }

                if configModified {
                    PRGateConfigModifiedBanner()
                }

                if workflowsModified {
                    PRGateWorkflowsModifiedBanner()
                }

                if let note = skippedNote {
                    PRGateSkippedBanner(note: note)
                }

                PRGateUnifiedLanesView(
                    pipeline: pipeline,
                    checks: checks,
                    isRunning: isRunning,
                    animateRunning: animateRunning,
                    now: now,
                    defaultExpandedFailedCount: codeFailedCount,
                    expandFastChecks: $expandFastChecks,
                    expandedFailureIds: $expandedFailureIds,
                    onInspectLogs: onInspectLogs,
                    onCancelTurn: onCancelTurn
                )

                if pipeline.hasSelfCheck && !pipeline.rows.isEmpty && !isRunning {
                    VStack(alignment: .leading, spacing: 6) {
                        HStack {
                            Spacer(minLength: 4)
                            Button {
                                withAnimation(reduceMotion ? nil : .spring(duration: 0.24, bounce: 0.0)) {
                                    showComparisonMatrix.toggle()
                                }
                            } label: {
                                HStack(spacing: 3) {
                                    Text(showComparisonMatrix ? "Hide matrix" : "Matrix")
                                    Image(systemName: showComparisonMatrix ? "chevron.up" : "chevron.down")
                                        .font(.system(size: 8.5, weight: .semibold))
                                }
                                .font(.system(size: theme.pointSize(.micro), weight: .semibold))
                                .foregroundStyle(p.accent)
                            }
                            .buttonStyle(.plain)
                        }

                        if showComparisonMatrix {
                            PRGatePipelineGridView(
                                rows: pipeline.rows,
                                showSelfCheckColumn: true,
                                animateRunning: false
                            )
                            .padding(8)
                            .background(theme.swiftUIColor("surface", fallback: p.surface), in: RoundedRectangle(cornerRadius: 7))
                            .overlay(RoundedRectangle(cornerRadius: 7).stroke(p.border, lineWidth: 1))
                        }
                    }
                }
            }
        }
        .onChange(of: isRunning) { wasRunning, nowRunning in
            if wasRunning && !nowRunning && canFoldSettled {
                holdGreenBeforeFold = true
                Task { @MainActor in
                    try? await Task.sleep(for: .milliseconds(600))
                    withAnimation(reduceMotion ? nil : .spring(duration: 0.28, bounce: 0.0)) {
                        holdGreenBeforeFold = false
                    }
                }
            } else if nowRunning {
                holdGreenBeforeFold = false
            }
        }
    }
}

// MARK: - 32pt 1-Line Settled Green Receipt Bar

private struct PRGateSettledReceiptBarView: View {
    @Environment(\.vesperTheme) private var theme

    let pipeline: PRGatePipeline
    let isExpanded: Bool
    let onToggleExpand: () -> Void

    private func compactStageTitle(_ raw: String) -> String {
        if let dotIdx = raw.range(of: "·") {
            return raw[dotIdx.upperBound...].trimmingCharacters(in: .whitespaces)
        }
        return raw
    }

    var body: some View {
        let p = theme.palette
        let doneColor = theme.swiftUIColor("state-done", fallback: .green)

        HStack(spacing: 6) {
            HStack(spacing: 4) {
                ForEach(Array(pipeline.stages.enumerated()), id: \.element.id) { idx, stage in
                    if idx > 0 {
                        Text("→")
                            .font(.system(size: theme.pointSize(.micro), weight: .medium))
                            .foregroundStyle(p.tertiaryText)
                    }
                    let color = pipelineToneColor(stage.tone, theme: theme)
                    HStack(spacing: 3) {
                        Image(systemName: stage.tone == .passed ? "checkmark" : pipelineToneIcon(stage.tone))
                            .font(.system(size: 9, weight: .bold))
                            .foregroundStyle(color)
                        Text(compactStageTitle(stage.title))
                            .font(.system(size: theme.pointSize(.micro), weight: .semibold))
                            .foregroundStyle(stage.tone == .passed ? doneColor : p.secondaryText)
                            .lineLimit(1)
                    }
                }
            }

            if !pipeline.settledSummary.isEmpty {
                Text("· \(formattedSettledTelemetry)")
                    .font(.system(size: theme.pointSize(.micro), design: .monospaced))
                    .foregroundStyle(p.secondaryText)
                    .lineLimit(1)
                    .truncationMode(.middle)
            }

            Spacer(minLength: 6)

            Button(action: onToggleExpand) {
                HStack(spacing: 3) {
                    Text(isExpanded ? "Hide" : "Matrix")
                    Image(systemName: isExpanded ? "chevron.up" : "chevron.down")
                        .font(.system(size: 8.5, weight: .semibold))
                }
                .font(.system(size: theme.pointSize(.micro), weight: .semibold))
                .foregroundStyle(p.accent)
            }
            .buttonStyle(.plain)
        }
        .padding(.horizontal, 10)
        .padding(.vertical, 7)
        .background(theme.swiftUIColor("surface", fallback: p.surface), in: RoundedRectangle(cornerRadius: 7))
        .overlay(
            RoundedRectangle(cornerRadius: 7)
                .stroke(p.border, lineWidth: 1)
        )
    }

    private var formattedSettledTelemetry: String {
        var parts: [String] = []
        let total = max(1, pipeline.rows.filter { !$0.isDeferred }.count)
        let passed = pipeline.rows.filter { !$0.isDeferred && !$0.isError }.count
        parts.append("\(passed)/\(total) passed")
        if pipeline.cachedCount > 0 {
            parts.append("⚡ \(pipeline.cachedCount) cached")
        }
        if pipeline.deferredCount > 0 {
            parts.append("↗ \(pipeline.deferredCount) on CI")
        }
        if let tail = pipeline.settledSummary.components(separatedBy: " · ").last,
           tail.hasSuffix("ms") || tail.hasSuffix("s") {
            parts.append(tail)
        }
        return parts.joined(separator: " · ")
    }
}

// MARK: - Compact 28pt Connected Stepper Rail

private struct PRGateConnectedStepperRail: View {
    @Environment(\.vesperTheme) private var theme

    let stages: [PRGatePipeline.Stage]
    let animate: Bool

    var body: some View {
        let p = theme.palette

        HStack(spacing: 8) {
            ForEach(Array(stages.enumerated()), id: \.element.id) { index, stage in
                if index > 0 {
                    Rectangle()
                        .fill(theme.swiftUIColor("border-strong", fallback: p.border))
                        .frame(minWidth: 10, maxWidth: 28, minHeight: 1, maxHeight: 1)
                }

                let color = pipelineToneColor(stage.tone, theme: theme)
                HStack(spacing: 5) {
                    if stage.tone == .running {
                        PRGateCalmProgressArc(color: color, size: 11, lineWidth: 1.75, animate: animate)
                    } else {
                        Image(systemName: pipelineToneIcon(stage.tone))
                            .font(.system(size: 10.5, weight: .semibold))
                            .foregroundStyle(color)
                    }

                    Text(stage.title)
                        .font(.system(size: theme.pointSize(.small), weight: stage.tone == .pending ? .medium : .semibold))
                        .foregroundStyle(stage.tone == .pending ? p.secondaryText : p.text)
                        .lineLimit(1)

                    if !stage.detail.isEmpty {
                        Text(stage.detail)
                            .font(.system(size: theme.pointSize(.micro), design: .monospaced))
                            .foregroundStyle(stage.tone == .running || stage.tone == .warning || stage.tone == .failed ? color : p.tertiaryText)
                            .lineLimit(1)
                            .truncationMode(.tail)
                    }
                }
                .help(stage.detail)

                if index == stages.count - 1 {
                    Spacer(minLength: 0)
                }
            }
        }
        .padding(.horizontal, 10)
        .padding(.vertical, 6)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(theme.swiftUIColor("surface", fallback: p.surface), in: RoundedRectangle(cornerRadius: 7))
        .overlay(
            RoundedRectangle(cornerRadius: 7)
                .stroke(p.border, lineWidth: 1)
        )
    }
}

// MARK: - Unified Pool-Aware Lanes (Fast Strip + Pool Rows + Deferred CI Strip)

private struct PRGateUnifiedLanesView: View {
    @Environment(\.vesperTheme) private var theme
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    let pipeline: PRGatePipeline
    let checks: [ChatPRGateCheck]
    let isRunning: Bool
    let animateRunning: Bool
    let now: Date
    let defaultExpandedFailedCount: Int
    @Binding var expandFastChecks: Bool
    @Binding var expandedFailureIds: Set<String>
    var onInspectLogs: (() -> Void)? = nil
    var onCancelTurn: (() -> Void)? = nil

    var body: some View {
        let passedTier1 = checks.filter { $0.tier == 1 && $0.status == .passed && !$0.isEnvironmentError() && !$0.isDeferredToCi() }
        let collapseFast = passedTier1.count >= 2
        let collapsedIds = (collapseFast && !expandFastChecks) ? Set(passedTier1.map(\.id)) : Set<String>()
        let visibleChecks = checks.filter { !$0.isDeferredToCi() && !collapsedIds.contains($0.id) }
        let hasActivePool = checks.contains { $0.status == .running }

        VStack(alignment: .leading, spacing: 5) {
            if collapseFast {
                PRGateFastChecksSummaryStrip(
                    count: passedTier1.count,
                    labels: pipeline.fastPassedLabels,
                    durationMs: pipeline.fastPassedDurationMs.map(Int.init),
                    isExpanded: expandFastChecks,
                    onToggle: {
                        withAnimation(reduceMotion ? nil : .spring(duration: 0.22, bounce: 0.0)) {
                            expandFastChecks.toggle()
                        }
                    }
                )
            }

            ForEach(visibleChecks) { check in
                let pool = pipeline.poolBadge(for: check.id)
                if check.status == .running {
                    PRGateActiveCheckCardView(
                        check: check,
                        poolBadge: pool,
                        animateRunning: animateRunning,
                        now: now,
                        onInspectLogs: onInspectLogs,
                        onCancelTurn: onCancelTurn
                    )
                } else if check.isEnvironmentError() {
                    let expandedEnv = expandedFailureIds.contains(check.id) || pipeline.errorCount <= 2
                    PRGateEnvironmentErrorCardView(
                        check: check,
                        poolBadge: pool,
                        isExpanded: expandedEnv,
                        onToggleExpand: { toggleExpanded(check.id) }
                    )
                } else {
                    let defaultExpanded = check.status == .failed && defaultExpandedFailedCount > 0 && defaultExpandedFailedCount <= 2
                    let expandedRow = defaultExpanded ? !expandedFailureIds.contains(check.id) : expandedFailureIds.contains(check.id)
                    PRGateCheckRowView(
                        check: check,
                        poolBadge: pool,
                        hasSiblingPoolRunning: isRunning && hasActivePool,
                        animateRunning: animateRunning,
                        isExpanded: expandedRow,
                        onToggleExpand: { toggleExpanded(check.id) }
                    )
                }
            }

            if pipeline.deferredCount > 0 {
                PRGateDeferredChecksStrip(
                    count: Int(pipeline.deferredCount),
                    names: pipeline.deferredNames
                )
            }
        }
    }

    private func toggleExpanded(_ id: String) {
        if expandedFailureIds.contains(id) {
            expandedFailureIds.remove(id)
        } else {
            expandedFailureIds.insert(id)
        }
    }
}

private struct PRGateFastChecksSummaryStrip: View {
    @Environment(\.vesperTheme) private var theme

    let count: Int
    let labels: [String]
    let durationMs: Int?
    let isExpanded: Bool
    let onToggle: () -> Void

    var body: some View {
        let p = theme.palette
        let done = theme.swiftUIColor("state-done", fallback: .green)

        Button(action: onToggle) {
            HStack(spacing: 6) {
                Image(systemName: "checkmark")
                    .font(.system(size: 10, weight: .bold))
                    .foregroundStyle(done)

                Text("\(count) fast checks passed")
                    .font(.system(size: theme.pointSize(.small), weight: .semibold))
                    .foregroundStyle(p.text)
                    .lineLimit(1)

                if !labels.isEmpty {
                    Text(labels.joined(separator: " · "))
                        .font(.system(size: theme.pointSize(.micro)))
                        .foregroundStyle(p.tertiaryText)
                        .lineLimit(1)
                        .truncationMode(.tail)
                }

                Spacer(minLength: 4)

                if let ms = durationMs, ms >= 0 {
                    Text(formatGateDuration(ms))
                        .font(.system(size: theme.pointSize(.micro), design: .monospaced))
                        .monospacedDigit()
                        .foregroundStyle(done)
                }

                Image(systemName: isExpanded ? "chevron.up" : "chevron.down")
                    .font(.system(size: 8.5, weight: .semibold))
                    .foregroundStyle(done.opacity(0.85))
            }
            .padding(.horizontal, 9)
            .padding(.vertical, 5)
            .frame(maxWidth: .infinity, alignment: .leading)
            .background(done.opacity(theme.mode == .dark ? 0.08 : 0.07), in: RoundedRectangle(cornerRadius: 6))
            .overlay(
                RoundedRectangle(cornerRadius: 6)
                    .stroke(done.opacity(0.22), lineWidth: 0.75)
            )
        }
        .buttonStyle(.plain)
    }
}

private struct PRGateDeferredChecksStrip: View {
    @Environment(\.vesperTheme) private var theme

    let count: Int
    let names: [String]

    var body: some View {
        let p = theme.palette
        let ciColor = theme.swiftUIColor("state-review", fallback: .blue)

        HStack(spacing: 6) {
            Image(systemName: "arrow.up.right")
                .font(.system(size: 10, weight: .bold))
                .foregroundStyle(ciColor)

            Text("\(count) check\(count == 1 ? "" : "s") deferred to GitHub CI")
                .font(.system(size: theme.pointSize(.micro), weight: .semibold))
                .foregroundStyle(p.secondaryText)
                .lineLimit(1)

            if !names.isEmpty {
                Text(names.joined(separator: " · "))
                    .font(.system(size: theme.pointSize(.micro), design: .monospaced))
                    .foregroundStyle(p.tertiaryText)
                    .lineLimit(1)
                    .truncationMode(.tail)
            }

            Spacer(minLength: 4)
        }
        .padding(.horizontal, 9)
        .padding(.vertical, 5)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(ciColor.opacity(theme.mode == .dark ? 0.07 : 0.06), in: RoundedRectangle(cornerRadius: 6))
        .overlay(
            RoundedRectangle(cornerRadius: 6)
                .stroke(ciColor.opacity(0.22), lineWidth: 0.75)
        )
    }
}

private struct PRGateEnvironmentErrorCardView: View {
    @Environment(\.vesperTheme) private var theme

    let check: ChatPRGateCheck
    let poolBadge: String?
    let isExpanded: Bool
    let onToggleExpand: () -> Void

    var body: some View {
        let p = theme.palette
        let amber = theme.swiftUIColor("state-human", fallback: .orange)
        let diagnostic = (check.detail?.trimmingCharacters(in: .whitespacesAndNewlines)).flatMap { $0.isEmpty ? nil : $0 }
            ?? (check.summary?.trimmingCharacters(in: .whitespacesAndNewlines)).flatMap { $0.isEmpty ? nil : $0 }

        VStack(alignment: .leading, spacing: 5) {
            HStack(spacing: 6) {
                Image(systemName: "exclamationmark.triangle.fill")
                    .font(.system(size: 11.5, weight: .semibold))
                    .foregroundStyle(amber)

                if let poolBadge, !poolBadge.isEmpty {
                    PRGatePoolBadgePill(label: poolBadge, active: false)
                }

                Text(check.name)
                    .font(.system(size: theme.pointSize(.small), weight: .semibold))
                    .foregroundStyle(p.text)
                    .lineLimit(1)

                if let cause = check.causeCode, !cause.isEmpty {
                    Text(cause)
                        .font(.system(size: theme.pointSize(.micro), weight: .semibold, design: .monospaced))
                        .foregroundStyle(amber)
                        .padding(.horizontal, 5.5)
                        .padding(.vertical, 1.5)
                        .background(amber.opacity(0.18), in: RoundedRectangle(cornerRadius: 4))
                }

                if check.retried {
                    Text("1× retried")
                        .font(.system(size: max(9, theme.pointSize(.micro) - 0.5), weight: .medium, design: .monospaced))
                        .foregroundStyle(p.secondaryText)
                        .padding(.horizontal, 5)
                        .padding(.vertical, 1)
                        .background(p.border.opacity(0.55), in: Capsule())
                }

                Spacer(minLength: 4)

                if let ms = check.durationMs, ms > 0 {
                    Text(formatGateDuration(Int(ms)))
                        .font(.system(size: theme.pointSize(.micro), design: .monospaced))
                        .monospacedDigit()
                        .foregroundStyle(p.tertiaryText)
                }

                if diagnostic != nil {
                    Button(isExpanded ? "Hide" : "Details", action: onToggleExpand)
                        .buttonStyle(.plain)
                        .font(.system(size: theme.pointSize(.micro), weight: .medium))
                        .foregroundStyle(amber)
                }
            }

            Text("Environment or capability fault — not a code failure; automatic remediation skipped.")
                .font(.system(size: theme.pointSize(.micro)))
                .foregroundStyle(p.secondaryText)

            if isExpanded, let diagnostic {
                Text(diagnostic)
                    .font(.system(size: max(10, theme.pointSize(.micro)), design: .monospaced))
                    .foregroundStyle(amber.opacity(0.95))
                    .padding(7)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .background(theme.swiftUIColor("surface-sunken", fallback: p.background), in: RoundedRectangle(cornerRadius: 5))
                    .overlay(
                        RoundedRectangle(cornerRadius: 5)
                            .stroke(theme.swiftUIColor("border-subtle", fallback: p.border), lineWidth: 1)
                    )
                    .textSelection(.enabled)
            }
        }
        .padding(8)
        .background(amber.opacity(theme.mode == .dark ? 0.09 : 0.07), in: RoundedRectangle(cornerRadius: 8))
        .overlay(
            RoundedRectangle(cornerRadius: 8)
                .stroke(amber.opacity(0.42), lineWidth: 1)
        )
    }
}

private struct PRGatePoolBadgePill: View {
    @Environment(\.vesperTheme) private var theme

    let label: String
    let active: Bool

    var body: some View {
        let p = theme.palette
        Text(label)
            .font(.system(size: max(9.5, theme.pointSize(.micro) - 0.5), weight: active ? .semibold : .regular, design: .monospaced))
            .foregroundStyle(active ? p.accent : p.secondaryText)
            .padding(.horizontal, 5.5)
            .padding(.vertical, 1.5)
            .background(
                active ? p.accent.opacity(0.18) : theme.swiftUIColor("track", fallback: p.border).opacity(0.85),
                in: RoundedRectangle(cornerRadius: 4)
            )
            .lineLimit(1)
    }
}

// MARK: - Comparison Matrix (On-Demand Disclosure)

private struct PRGatePipelineGridView: View {
    @Environment(\.vesperTheme) private var theme

    let rows: [PRGatePipeline.Row]
    let showSelfCheckColumn: Bool
    let animateRunning: Bool

    var body: some View {
        let p = theme.palette
        Grid(alignment: .leading, horizontalSpacing: 12, verticalSpacing: 4) {
            GridRow {
                header("GATE")
                if showSelfCheckColumn {
                    header("SELF-CHECK")
                }
                header("STAGING")
            }
            Divider()
                .gridCellUnsizedAxes(.horizontal)
            ForEach(rows) { row in
                GridRow {
                    HStack(spacing: 5) {
                        if let pool = row.poolBadge, !pool.isEmpty {
                            PRGatePoolBadgePill(label: pool, active: false)
                        }
                        Text(row.name)
                            .font(.system(size: theme.pointSize(.small)))
                            .foregroundStyle(p.text)
                            .lineLimit(1)
                    }
                    .frame(maxWidth: .infinity, alignment: .leading)

                    if showSelfCheckColumn {
                        if let cell = row.selfCheck {
                            cellView(cell)
                        } else {
                            dashCell(help: "run_pr_gates didn't evaluate this gate")
                        }
                    }
                    if let cell = row.staging {
                        cellView(cell)
                    } else {
                        dashCell(help: "Runs after self-check when pushing")
                    }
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

    private func dashCell(help: String) -> some View {
        Text("—")
            .font(.system(size: theme.pointSize(.micro)))
            .foregroundStyle(theme.palette.tertiaryText)
            .help(help)
    }

    private func cellView(_ cell: PRGatePipeline.Cell) -> some View {
        let color = cell.isDeferred
            ? theme.swiftUIColor("state-review", fallback: .blue)
            : pipelineToneColor(cell.tone, theme: theme)
        let icon: String = {
            if cell.isDeferred { return "arrow.up.right" }
            if cell.isError { return "exclamationmark.triangle.fill" }
            if cell.reused { return "bolt.fill" }
            return pipelineToneIcon(cell.tone)
        }()
        return HStack(spacing: 4) {
            if cell.status == .running {
                PRGateCalmProgressArc(color: color, size: 10.5, lineWidth: 1.6, animate: animateRunning)
            } else {
                Image(systemName: icon)
                    .font(.system(size: 10, weight: .semibold))
                    .foregroundStyle(color)
            }
            Text(cell.label)
                .font(.system(size: theme.pointSize(.micro), design: .monospaced))
                .foregroundStyle(cell.reused || cell.isError || cell.isDeferred || cell.status == .running ? color : theme.palette.secondaryText)
                .lineLimit(1)
        }
        .help(cell.reused ? "Reused from content-addressed gate cache or self-check" : cell.label)
    }
}

private func pipelineToneIcon(_ tone: PRGatePipeline.Tone) -> String {
    switch tone {
    case .passed: return "checkmark.circle.fill"
    case .failed: return "xmark.circle.fill"
    case .warning: return "exclamationmark.triangle.fill"
    case .running: return "circle.dotted"
    case .pending: return "circle"
    }
}

private func pipelineToneColor(_ tone: PRGatePipeline.Tone, theme: ThemeTokens) -> Color {
    switch tone {
    case .passed: return theme.swiftUIColor("state-done", fallback: .green)
    case .failed: return theme.swiftUIColor("pill-blocked-fg", fallback: .red)
    case .warning: return theme.swiftUIColor("state-human", fallback: .orange)
    case .running: return theme.palette.accent
    case .pending: return theme.palette.tertiaryText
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

            if let spaceGates = proposal.proposedSpacePrGates {
                policySummaryBox(
                    gates: spaceGates,
                    scopeLabel: proposal.targetSpace.map { "Space: \($0.name)" } ?? "Space PR gates",
                    scopeFootnote: "Applies as a floor to every persona in this Space",
                    p: p
                )
            }

            if let gates = proposal.proposedPrGates {
                policySummaryBox(
                    gates: gates,
                    scopeLabel: proposal.targetPersona.map { "Persona: \($0.name)" },
                    scopeFootnote: nil,
                    p: p
                )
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

    @ViewBuilder
    private func policySummaryBox(
        gates: API.PersonaPRGates,
        scopeLabel: String?,
        scopeFootnote: String?,
        p: NativePalette
    ) -> some View {
        let enabledChips = PRGateConfigDisplay.enabledGateLabels(gates)
        VStack(alignment: .leading, spacing: 5) {
            HStack(spacing: 6) {
                if let scopeLabel {
                    Text(scopeLabel)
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
            if let scopeFootnote {
                Text(scopeFootnote)
                    .font(.system(size: theme.pointSize(.micro)))
                    .foregroundStyle(p.tertiaryText)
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

    private var cardTitle: String {
        let hasRepo = proposal.repository?.isEmpty == false
            && (proposal.proposedRepoConfig != nil || proposal.proposedGateStorage != nil)
        if let space = proposal.targetSpace {
            var targets = ["Space \(space.name)"]
            if let target = proposal.targetPersona { targets.append(target.name) }
            if hasRepo { targets.append("repo") }
            return "PR Quality Gates for \(targets.joined(separator: " & "))"
        }
        if let target = proposal.targetPersona, hasRepo {
            return "PR Quality Gates for \(target.name) & repo"
        }
        if let target = proposal.targetPersona {
            return "PR Quality Gates for \(target.name)"
        }
        if proposal.proposedSpacePrGates != nil {
            return hasRepo ? "Space & Repository PR Gates" : "Space PR Quality Gates"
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
                    invalidating: QueryInvalidation(resources: ["chats", "personas", "spaces", "repositories", "repository-push-policies"])
                )
            } catch {
                errorMessage = (error as? APIError)?.userMessage ?? error.localizedDescription
            }
            busy = false
        }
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

// MARK: - Calm Single-Focal-Point Motion & Fill-Bounded Progress

/// Smooth circular progress arc replacing asymmetric `arrow.triangle.2.circlepath`
/// rotation so active pool lanes have one balanced, centered motion indicator.
private struct PRGateCalmProgressArc: View {
    @Environment(\.vesperTheme) private var theme

    let color: Color
    var size: CGFloat = 12
    var lineWidth: CGFloat = 1.85
    let animate: Bool

    @State private var spinning = false

    var body: some View {
        ZStack {
            Circle()
                .stroke(theme.swiftUIColor("border-strong", fallback: theme.palette.border), lineWidth: lineWidth)
            Circle()
                .trim(from: 0.0, to: 0.68)
                .stroke(color, style: StrokeStyle(lineWidth: lineWidth, lineCap: .round))
                .rotationEffect(.degrees(spinning && animate ? 360 : 0))
                .animation(
                    animate ? .linear(duration: 1.25).repeatForever(autoreverses: false) : .default,
                    value: spinning
                )
        }
        .frame(width: size, height: size)
        .onAppear {
            if animate { spinning = true }
        }
        .onChange(of: animate) { _, active in
            spinning = active
        }
    }
}

/// Segmented progress bar whose shimmer is clipped strictly inside the active
/// in-flight segment rather than sweeping across the unfilled track.
private struct PRGateAnimatedProgressBar: View {
    @Environment(\.vesperTheme) private var theme

    let passed: Int
    let codeFailed: Int
    let errors: Int
    let skipped: Int
    let runningCount: Int
    let total: Int
    let running: Bool
    let accent: Color

    @State private var shimmerPhase: CGFloat = -0.65

    var body: some View {
        let p = theme.palette
        let denom = CGFloat(max(1, total))
        let passFrac = min(1.0, CGFloat(max(0, passed)) / denom)
        let errFrac = min(1.0 - passFrac, CGFloat(max(0, errors)) / denom)
        let failFrac = min(1.0 - passFrac - errFrac, CGFloat(max(0, codeFailed)) / denom)
        let skipFrac = min(1.0 - passFrac - errFrac - failFrac, CGFloat(max(0, skipped)) / denom)
        let usedFrac = passFrac + errFrac + failFrac + skipFrac
        let activeFrac = runningCount > 0
            ? min(max(0.08, CGFloat(runningCount) / denom), max(0.0, 1.0 - usedFrac))
            : 0.0

        GeometryReader { geo in
            let w = geo.size.width
            ZStack(alignment: .leading) {
                Capsule()
                    .fill(theme.swiftUIColor("track", fallback: p.border))

                HStack(spacing: 1.5) {
                    if passFrac > 0 {
                        Rectangle()
                            .fill(theme.swiftUIColor("state-done", fallback: .green))
                            .frame(width: max(3, w * passFrac))
                    }
                    if errFrac > 0 {
                        Rectangle()
                            .fill(theme.swiftUIColor("state-human", fallback: .orange))
                            .frame(width: max(3, w * errFrac))
                    }
                    if failFrac > 0 {
                        Rectangle()
                            .fill(theme.swiftUIColor("pill-blocked-fg", fallback: .red))
                            .frame(width: max(3, w * failFrac))
                    }
                    if skipFrac > 0 {
                        Rectangle()
                            .fill(p.tertiaryText.opacity(0.45))
                            .frame(width: max(3, w * skipFrac))
                    }
                    if activeFrac > 0 {
                        let activeW = max(18, w * activeFrac)
                        ZStack(alignment: .leading) {
                            Rectangle()
                                .fill(accent.opacity(0.36))
                            if running {
                                LinearGradient(
                                    colors: [.clear, accent.opacity(0.95), .clear],
                                    startPoint: .leading,
                                    endPoint: .trailing
                                )
                                .frame(width: max(16, activeW * 0.65))
                                .offset(x: shimmerPhase * activeW)
                            }
                        }
                        .frame(width: activeW)
                        .clipped()
                    }
                }
                .clipShape(Capsule())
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
                shimmerPhase = -0.65
            }
        }
    }

    private func startShimmer() {
        shimmerPhase = -0.65
        withAnimation(.easeInOut(duration: 1.55).repeatForever(autoreverses: false)) {
            shimmerPhase = 1.05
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

/// A branch that changes GitHub Actions workflows runs them once it exists on GitHub, so such a
/// push always waits here for the person, even on a repository they always allow.
private struct PRGateWorkflowsModifiedBanner: View {
    @Environment(\.vesperTheme) private var theme

    var body: some View {
        let warn = theme.swiftUIColor("state-human", fallback: .orange)
        HStack(spacing: 6) {
            Image(systemName: "gearshape.2.fill")
                .font(.system(size: 11, weight: .semibold))
            Text("Changes .github/workflows/ — they run on GitHub once this branch is pushed; review them before approving. Auto-push blocked.")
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
            } else {
                Circle()
                    .fill(toneColor)
                    .frame(width: 5, height: 5)
            }
            Text(liveness.badgeLabel())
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
    let poolBadge: String?
    let animateRunning: Bool
    let now: Date
    var onInspectLogs: (() -> Void)? = nil
    var onCancelTurn: (() -> Void)? = nil

    @State private var showFullTail = false

    var body: some View {
        let p = theme.palette
        let liveness = check.liveness(nowEpoch: now.timeIntervalSince1970)
        let cardAccent: Color = {
            if let liveness {
                if liveness.isStuck() { return theme.swiftUIColor("pill-blocked-fg", fallback: .red) }
                if liveness.isQuiet() { return theme.swiftUIColor("state-human", fallback: .orange) }
            }
            return p.accent
        }()
        let liveMs = check.liveDurationMs(nowEpoch: now.timeIntervalSince1970).map(Int.init)
        let activeSubs = check.subcommands.filter { !$0.isDeferredToCi() }

        VStack(alignment: .leading, spacing: 6) {
            HStack(alignment: .center, spacing: 6) {
                PRGateCalmProgressArc(
                    color: cardAccent,
                    size: 13,
                    lineWidth: 2.0,
                    animate: animateRunning
                )

                if let poolBadge, !poolBadge.isEmpty {
                    PRGatePoolBadgePill(label: poolBadge, active: true)
                }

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
                } else if let cmd = check.command, !cmd.isEmpty, activeSubs.isEmpty {
                    Text(cmd)
                        .font(.system(size: theme.pointSize(.micro), design: .monospaced))
                        .foregroundStyle(p.secondaryText)
                        .lineLimit(1)
                        .truncationMode(.tail)
                }

                Spacer(minLength: 4)

                if let liveness {
                    ChatLivenessHeartbeatBadgeView(liveness: liveness, animate: false)
                }

                if let liveMs, liveMs >= 1000 {
                    Text(formatGateClock(liveMs))
                        .font(.system(size: theme.pointSize(.micro), weight: .semibold, design: .monospaced))
                        .monospacedDigit()
                        .foregroundStyle(p.secondaryText)
                }
            }

            if !activeSubs.isEmpty {
                PRGateSubcommandPillsRow(subcommands: activeSubs)
            }

            if let done = check.progressDone, let total = check.progressTotal, total > 0 {
                let frac = min(1.0, max(0.0, CGFloat(done) / CGFloat(total)))
                VStack(alignment: .leading, spacing: 3) {
                    GeometryReader { geo in
                        ZStack(alignment: .leading) {
                            Capsule()
                                .fill(theme.swiftUIColor("track", fallback: p.border))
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

            if let liveness, liveness.isQuiet() {
                HStack(spacing: 8) {
                    Text(
                        liveness.isStuck()
                            ? "No output for \(ChatTurnActivity.formatSpan(ms: liveness.secondsAgo() * 1000)). Check the live tail or cancel this turn."
                            : "Long compile, link, or database test suite in progress — timer still active."
                    )
                    .font(.system(size: theme.pointSize(.micro)))
                    .foregroundStyle(liveness.isStuck() ? theme.swiftUIColor("pill-blocked-fg", fallback: .red) : theme.swiftUIColor("state-human", fallback: .orange))
                    .fixedSize(horizontal: false, vertical: true)

                    Spacer(minLength: 4)

                    if liveness.isStuck() {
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

            if !check.tailLines.isEmpty {
                PRGateLiveTailWellView(
                    gateName: check.name,
                    lines: check.tailLines,
                    totalLines: max(Int(check.tailTotalLines), check.tailLines.count),
                    showFullTail: $showFullTail
                )
            }
        }
        .padding(8)
        .background(
            cardAccent.opacity(theme.mode == .dark ? 0.08 : 0.06),
            in: RoundedRectangle(cornerRadius: 8)
        )
        .overlay(
            RoundedRectangle(cornerRadius: 8)
                .stroke(cardAccent.opacity(liveness?.isQuiet() == true ? 0.45 : 0.36), lineWidth: 1)
        )
    }
}

private struct PRGateSubcommandPillsRow: View {
    @Environment(\.vesperTheme) private var theme
    let subcommands: [ChatPRGateSubcommand]

    var body: some View {
        let p = theme.palette
        let doneColor = theme.swiftUIColor("state-done", fallback: .green)
        let warnColor = theme.swiftUIColor("state-human", fallback: .orange)
        let failColor = theme.swiftUIColor("pill-blocked-fg", fallback: .red)

        ScrollView(.horizontal, showsIndicators: false) {
            HStack(spacing: 5) {
                ForEach(subcommands) { sub in
                    let isRunning = sub.status == .running
                    let tint: Color = {
                        if sub.isEnvironmentError() { return warnColor }
                        return switch sub.status {
                        case .passed: doneColor
                        case .failed: failColor
                        case .running: p.accent
                        case .pending, .skipped: p.tertiaryText
                        }
                    }()
                    HStack(spacing: 4) {
                        if sub.isEnvironmentError() {
                            Image(systemName: "exclamationmark.triangle.fill")
                                .font(.system(size: 9, weight: .bold))
                                .foregroundStyle(warnColor)
                        } else {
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
                                Circle()
                                    .fill(p.accent)
                                    .frame(width: 5, height: 5)
                            case .pending, .skipped:
                                Image(systemName: "circle")
                                    .font(.system(size: 8.5, weight: .medium))
                                    .foregroundStyle(p.tertiaryText)
                            }
                        }
                        Text(sub.name)
                            .font(.system(size: theme.pointSize(.micro), weight: isRunning ? .semibold : .medium))
                            .foregroundStyle(isRunning ? p.text : p.secondaryText)
                            .lineLimit(1)
                        if let ms = sub.durationMs, ms >= 1000 {
                            Text("· \(formatGateDuration(Int(ms)))")
                                .font(.system(size: theme.pointSize(.micro), design: .monospaced))
                                .monospacedDigit()
                                .foregroundStyle(p.tertiaryText)
                        }
                    }
                    .padding(.horizontal, 6.5)
                    .padding(.vertical, 2.5)
                    .background(
                        isRunning ? tint.opacity(0.15) : theme.swiftUIColor("surface-sunken", fallback: p.surface),
                        in: Capsule()
                    )
                    .overlay(Capsule().stroke(isRunning ? tint.opacity(0.38) : p.border.opacity(0.65), lineWidth: 0.75))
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
                Text("LIVE OUTPUT")
                    .font(.system(size: max(9, theme.pointSize(.micro) - 1), weight: .semibold, design: .monospaced))
                    .foregroundStyle(p.tertiaryText)
                Spacer(minLength: 4)
                Button {
                    showFullTail = true
                } label: {
                    HStack(spacing: 3) {
                        Text("Full log (\(totalLines) lines)")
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
        .transaction { tx in
            tx.animation = nil
        }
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
    let poolBadge: String?
    var hasSiblingPoolRunning = false
    let animateRunning: Bool
    let isExpanded: Bool
    let onToggleExpand: () -> Void

    var body: some View {
        let p = theme.palette
        let doneColor = theme.swiftUIColor("state-done", fallback: .green)
        let hasDetail = check.detail?.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty == false
        let subBreakdown = check.compactSubcommandBreakdown()
        let waitingOnPoolHint: String? = {
            guard check.status == .pending, hasSiblingPoolRunning else { return nil }
            if poolBadge?.contains("mac") == true {
                return "waiting on artifact / mac pool"
            }
            return "waiting on pool"
        }()

        VStack(alignment: .leading, spacing: 4) {
            HStack(alignment: .center, spacing: 6) {
                statusGlyph(p: p)
                    .frame(width: 14, height: 14)

                if let poolBadge, !poolBadge.isEmpty {
                    PRGatePoolBadgePill(label: poolBadge, active: false)
                }

                Text(check.name)
                    .font(.system(size: theme.pointSize(.small), weight: check.status == .failed ? .semibold : .medium))
                    .foregroundStyle(check.status == .pending || check.status == .skipped ? p.secondaryText : p.text)
                    .lineLimit(1)

                if check.reused {
                    HStack(spacing: 2.5) {
                        Image(systemName: "bolt.fill")
                            .font(.system(size: 8, weight: .bold))
                        Text("Cached")
                    }
                    .font(.system(size: max(9, theme.pointSize(.micro) - 0.5), weight: .semibold))
                    .foregroundStyle(doneColor)
                    .padding(.horizontal, 5.5)
                    .padding(.vertical, 1)
                    .background(doneColor.opacity(0.13), in: Capsule())
                }

                if check.retried {
                    Text("1× retried")
                        .font(.system(size: max(9, theme.pointSize(.micro) - 0.5), weight: .medium, design: .monospaced))
                        .foregroundStyle(p.secondaryText)
                        .padding(.horizontal, 5)
                        .padding(.vertical, 1)
                        .background(p.border.opacity(0.55), in: Capsule())
                }

                if let waitingOnPoolHint {
                    Text(waitingOnPoolHint)
                        .font(.system(size: theme.pointSize(.micro), design: .monospaced))
                        .foregroundStyle(p.tertiaryText)
                        .lineLimit(1)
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

                if check.status == .pending {
                    Text("queued")
                        .font(.system(size: theme.pointSize(.micro), design: .monospaced))
                        .foregroundStyle(p.tertiaryText)
                } else if let ms = check.durationMs, ms > 0 {
                    Text(formatGateDuration(Int(ms)))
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
            .padding(.horizontal, 8)
            .padding(.vertical, 5)
            .background(theme.swiftUIColor("surface", fallback: p.surface), in: RoundedRectangle(cornerRadius: 6))
            .overlay(
                RoundedRectangle(cornerRadius: 6)
                    .stroke(
                        check.status == .failed
                            ? theme.swiftUIColor("pill-blocked-fg", fallback: .red).opacity(0.35)
                            : p.border,
                        lineWidth: 0.75
                    )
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
            Image(systemName: "checkmark")
                .font(.system(size: 10.5, weight: .bold))
                .foregroundStyle(theme.swiftUIColor("state-done", fallback: .green))
        case .failed:
            Image(systemName: "xmark.circle.fill")
                .font(.system(size: 12, weight: .semibold))
                .foregroundStyle(theme.swiftUIColor("pill-blocked-fg", fallback: .red))
        case .skipped:
            Image(systemName: "minus.circle")
                .font(.system(size: 11.5, weight: .medium))
                .foregroundStyle(p.tertiaryText)
        case .pending:
            Image(systemName: "circle.dashed")
                .font(.system(size: 11, weight: .medium))
                .foregroundStyle(p.tertiaryText)
        case .running:
            PRGateCalmProgressArc(color: p.accent, size: 12, lineWidth: 1.8, animate: animateRunning)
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
    ccChatPrGateDuration(ms: Int64(ms))
}

private func formatGateClock(_ ms: Int) -> String {
    let totalSecs = max(0, ms / 1000)
    let mins = totalSecs / 60
    let secs = totalSecs % 60
    return String(format: "%02d:%02d", mins, secs)
}
