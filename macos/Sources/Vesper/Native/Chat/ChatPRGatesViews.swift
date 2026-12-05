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

            VStack(alignment: .leading, spacing: 4) {
                ForEach(state.checks) { check in
                    PRGateCheckRowView(
                        check: check,
                        animateRunning: shouldAnimate,
                        isExpanded: expandedFailureIds.contains(check.id),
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

    @State private var expanded: Bool = false
    @State private var expandedFailureIds: Set<String> = []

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
        report.checks.map { c in
            ChatPRGateCheck(
                id: c.id,
                name: c.name,
                tier: c.tier,
                category: c.category,
                status: ChatPRGateCheckStatus(rawValue: c.status.rawValue) ?? .pending,
                summary: c.summary,
                detail: c.detail,
                command: c.command,
                source: c.source,
                durationMs: c.durationMs,
                blocking: c.blocking
            )
        }
    }

    var body: some View {
        let p = theme.palette
        let accent = receiptAccent(p: p)
        let completed = report.passedCount + report.failedCount + report.skippedCount

        VStack(alignment: .leading, spacing: 7) {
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

                    if let preset = report.preset, !preset.isEmpty {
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

                    if let src = report.configSource, !src.isEmpty, src != "none" {
                        Text(src)
                            .font(.system(size: theme.pointSize(.micro), design: .monospaced))
                            .foregroundStyle(p.tertiaryText)
                            .lineLimit(1)
                    }

                    Text("\(completed)/\(max(report.totalCount, checks.count))")
                        .font(.system(size: theme.pointSize(.micro), weight: .semibold, design: .monospaced))
                        .monospacedDigit()
                        .foregroundStyle(p.secondaryText)

                    if !isRunning && report.failedCount == 0 {
                        Image(systemName: showChecklist ? "chevron.up" : "chevron.down")
                            .font(.system(size: 10, weight: .semibold))
                            .foregroundStyle(p.tertiaryText)
                    }
                }
                .contentShape(Rectangle())
            }
            .buttonStyle(.plain)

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

            if showChecklist && !checks.isEmpty {
                VStack(alignment: .leading, spacing: 4) {
                    ForEach(checks) { check in
                        let defaultExpanded = check.status == .failed && report.failedCount <= 2
                        let expandedRow = defaultExpanded ? !expandedFailureIds.contains(check.id) : expandedFailureIds.contains(check.id)
                        PRGateCheckRowView(
                            check: check,
                            animateRunning: shouldAnimate,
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
        .padding(9)
        .background(accent.opacity(theme.mode == .dark ? 0.08 : 0.05), in: RoundedRectangle(cornerRadius: 8))
        .overlay(
            RoundedRectangle(cornerRadius: 8)
                .stroke(accent.opacity(0.28), lineWidth: 1)
        )
    }

    private var summaryHeadline: String {
        if isRunning {
            if let active = checks.first(where: { $0.status == .running }) {
                return "Running \(active.name)…"
            }
            return "Verifying PR quality gates…"
        }
        if report.failedCount > 0 {
            return "\(report.failedCount) of \(max(report.totalCount, checks.count)) quality gate\(report.failedCount == 1 ? "" : "s") failed"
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
            return p.accent
        }
        return theme.swiftUIColor("state-done", fallback: .green)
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

        VStack(alignment: .leading, spacing: 4) {
            HStack(alignment: .center, spacing: 7) {
                statusGlyph(p: p)
                    .frame(width: 14, height: 14)

                Text(check.name)
                    .font(.system(size: theme.pointSize(.small), weight: isRunning || check.status == .failed ? .semibold : .medium))
                    .foregroundStyle(check.status == .pending || check.status == .skipped ? p.secondaryText : p.text)
                    .lineLimit(1)

                if isRunning, let cmd = check.command, !cmd.isEmpty {
                    Text(cmd)
                        .font(.system(size: theme.pointSize(.micro), design: .monospaced))
                        .foregroundStyle(p.accent)
                        .lineLimit(1)
                        .truncationMode(.tail)
                        .padding(.horizontal, 5)
                        .padding(.vertical, 1)
                        .background(p.accent.opacity(0.12), in: RoundedRectangle(cornerRadius: 4))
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
