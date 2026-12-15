import SwiftUI
import VesperClient
import VesperCore

// MARK: - Pinned Top Goal Banner (Screens 2–5)

struct ChatGoalBannerView: View {
    @Environment(NativeScreenContext.self) private var context
    @Environment(\.vesperTheme) private var theme

    let chatId: String
    let onOpenInspector: () -> Void

    @State private var busy = false

    var body: some View {
        let state = context.chatGoalState(chatId)
        Group {
            if let goal = state?.goal {
                bannerContent(goal)
            }
        }
        .observingChatGoal(chatId: chatId)
    }

    private func bannerContent(_ goal: API.GoalRun) -> some View {
        let p = theme.palette
        let met = goal.criteria.filter { $0.status == "met" }.count
        let model = glBuildBanner(input: GlBannerInput(
            status: goal.status,
            title: goal.title,
            currentIteration: Int32(goal.currentIteration),
            maxIterations: Int32(goal.maxIterations),
            criteriaMet: Int32(met),
            criteriaTotal: Int32(goal.criteria.count),
            tokensUsed: Int64(goal.tokensUsedWorker + goal.tokensUsedVerifier),
            maxTokens: Int64(goal.maxTokens),
            spendUsd: goal.spendUsdWorker + goal.spendUsdVerifier,
            maxSpendUsd: goal.maxSpendUsd,
            elapsedWallSec: Int32(goal.elapsedWallSec),
            maxWallClockSec: Int32(goal.maxWallClockSec)
        ))
        let accentColor: Color = switch model.statusTone {
        case "warning": theme.swiftUIColor("state-human", fallback: .orange)
        case "success": theme.swiftUIColor("state-done", fallback: .green)
        case "accent": theme.swiftUIColor("pill-human-fg", fallback: .purple)
        default: p.secondaryText
        }

        return HStack(spacing: 10) {
            ZStack {
                Circle()
                    .fill(accentColor.opacity(0.18))
                    .frame(width: 14, height: 14)
                Circle()
                    .fill(accentColor)
                    .frame(width: 7, height: 7)
            }

            Button {
                onOpenInspector()
            } label: {
                HStack(spacing: 7) {
                    Text(model.statusLabel)
                        .font(.system(size: 11.5, weight: .semibold))
                        .foregroundStyle(accentColor)
                        .lineLimit(1)
                    Text(goal.title)
                        .font(.system(size: 12, weight: .medium))
                        .foregroundStyle(p.text)
                        .lineLimit(1)
                    Text("· \(model.criteriaLabel)")
                        .font(.system(size: 11.5))
                        .foregroundStyle(p.secondaryText)
                        .lineLimit(1)
                }
            }
            .buttonStyle(.plain)

            GoalCriteriaProgressBar(criteria: goal.criteria)

            Spacer(minLength: 8)

            HStack(spacing: 8) {
                Text(model.tokensLabel)
                Text("·")
                Text(model.spendLabel)
                Text("·")
                Text(model.wallLabel)
            }
            .font(.system(size: 10.5).monospacedDigit())
            .foregroundStyle(p.tertiaryText)
            .lineLimit(1)

            if model.canPause {
                Button("Pause") {
                    Task {
                        busy = true
                        defer { busy = false }
                        _ = await ChatGoalActions.apply(context, chatId: chatId, request: API.pauseGoal(goalId: goal.id))
                    }
                }
                .buttonStyle(.bordered)
                .controlSize(.mini)
                .disabled(busy)
            } else if model.canResume {
                Button("Resume") {
                    Task {
                        busy = true
                        defer { busy = false }
                        _ = await ChatGoalActions.apply(
                            context,
                            chatId: chatId,
                            request: API.continueGoal(goalId: goal.id, body: API.GoalContinueRequest())
                        )
                    }
                }
                .buttonStyle(.borderedProminent)
                .controlSize(.mini)
                .disabled(busy)
            }

            Button {
                onOpenInspector()
            } label: {
                Image(systemName: "sidebar.right")
                    .font(.system(size: 11, weight: .medium))
                    .foregroundStyle(p.secondaryText)
            }
            .buttonStyle(.plain)
            .help("Open Goal inspector")
        }
        .padding(.horizontal, 14)
        .padding(.vertical, 8)
        .background(p.surface)
        .overlay(alignment: .bottom) {
            Rectangle()
                .fill(theme.swiftUIColor("border-subtle", fallback: p.border).opacity(0.65))
                .frame(height: 1)
        }
    }
}

struct GoalCriteriaProgressBar: View {
    @Environment(\.vesperTheme) private var theme
    let criteria: [API.GoalCriterion]

    var body: some View {
        let p = theme.palette
        HStack(spacing: 3) {
            ForEach(criteria, id: \.id) { crit in
                let fill: Color = switch crit.status {
                case "met": theme.swiftUIColor("state-done", fallback: .green)
                case "in_progress": theme.swiftUIColor("pill-human-fg", fallback: .purple)
                case "unmet": theme.swiftUIColor("state-waiting", fallback: .orange).opacity(0.75)
                default: p.border
                }
                RoundedRectangle(cornerRadius: 2)
                    .fill(fill)
                    .frame(width: 14, height: 5)
                    .help("\(crit.text) (\(crit.status))")
            }
        }
    }
}

// MARK: - Isolated Thread Slot (Past Iterations, Brief, Verdict, Paused, Done, 1b/1c Proposals)

struct ChatGoalThreadSlot: View {
    @Environment(NativeScreenContext.self) private var context
    @Environment(\.vesperTheme) private var theme

    let chatId: String
    let personas: [API.Persona]
    let harnessModels: [API.ChatHarnessModels]

    @State private var editingProposal: EditingGoalProposal? = nil

    var body: some View {
        let state = context.chatGoalState(chatId)
        VStack(alignment: .leading, spacing: 10) {
            if let state {
                let pendingProposals = state.proposals.filter { $0.status == "pending" }
                ForEach(pendingProposals, id: \.id) { proposal in
                    ChatGoalProposalCardView(
                        chatId: chatId,
                        proposal: proposal,
                        defaultVerifier: state.defaultVerifier,
                        personas: personas,
                        onOpenEditor: { editingProposal = EditingGoalProposal(proposal: proposal) }
                    )
                }

                if let goal = state.goal {
                    let pastSection = glGroupPastIterations(
                        iterations: state.iterations.map { it in
                            GlIterationSummaryInput(
                                id: it.id,
                                iterationNum: Int32(it.iterationNum),
                                verdictStatus: it.verdictStatus,
                                criteriaMetCount: Int32(it.criteriaMetCount),
                                criteriaTotalCount: Int32(it.criteriaTotalCount),
                                filesChangedCount: Int32(it.filesChangedCount),
                                totalTokens: Int64(it.workerTokens + it.verifierTokens),
                                durationSec: Int32(it.durationSec),
                                checkpointNote: it.progress.checkpointNote,
                                integrityFlagCount: Int32(it.integrityFlags.filter { !$0.approved }.count)
                            )
                        },
                        activeIterationNum: Int32(goal.currentIteration)
                    )
                    let needsDecision = ["verdict_countdown", "awaiting_approval", "paused_needs_you"].contains(goal.status)
                    if needsDecision {
                        if pastSection.groupedOlderLabel != nil || !pastSection.recentCollapsedEntries.isEmpty {
                            ChatGoalPastIterationsView(section: pastSection)
                        }
                    } else {
                        ChatGoalResultView(pastSection: pastSection, goal: goal, iterations: state.iterations, personas: personas)
                            .id(goal.id)
                    }

                    if goal.status == "verdict_countdown" || goal.status == "awaiting_approval",
                       let latestIter = state.iterations.last {
                        ChatGoalVerdictCardView(
                            chatId: chatId,
                            goal: goal,
                            iteration: latestIter,
                            personas: personas
                        )
                    } else if goal.status == "paused_needs_you" {
                        ChatGoalPausedCardView(
                            chatId: chatId,
                            goal: goal,
                            iterations: state.iterations
                        )
                    }
                }
            }
        }
        .sheet(item: $editingProposal) { target in
            if let state = context.chatGoalState(chatId) {
                ChatGoalContractPopover(
                    chatId: chatId,
                    personas: personas,
                    harnessModels: harnessModels,
                    repoName: nil,
                    initialDraftText: "",
                    initialSeed: GoalContractDraftSeed.fromProposal(target.proposal, defaultVerifier: state.defaultVerifier),
                    onDismiss: { editingProposal = nil },
                    onStarted: { editingProposal = nil }
                )
                .environment(context)
                .environment(\.vesperTheme, theme)
            }
        }
        .observingChatGoal(chatId: chatId)
    }
}

private struct EditingGoalProposal: Identifiable {
    let proposal: API.GoalProposal
    var id: String { proposal.id }
}

// MARK: - Collapsed Past Iterations (Screen 2)

private struct ChatGoalPastIterationsView: View {
    @Environment(\.vesperTheme) private var theme
    let section: GlThreadIterationSection
    @State private var showOlder = false

    var body: some View {
        let p = theme.palette
        VStack(alignment: .leading, spacing: 4) {
            if let label = section.groupedOlderLabel {
                Button {
                    showOlder.toggle()
                } label: {
                    HStack(spacing: 6) {
                        Image(systemName: showOlder ? "chevron.down" : "chevron.right")
                            .font(.system(size: 9.5, weight: .semibold))
                        Text(label)
                            .font(.system(size: 11.5, weight: .medium))
                        Spacer()
                    }
                    .foregroundStyle(p.secondaryText)
                    .padding(.horizontal, 10)
                    .padding(.vertical, 6)
                    .background(p.surface, in: RoundedRectangle(cornerRadius: 7))
                    .overlay(RoundedRectangle(cornerRadius: 7).stroke(p.border.opacity(0.8), lineWidth: 1))
                }
                .buttonStyle(.plain)

                if showOlder {
                    ForEach(section.groupedOlderEntries, id: \.id) { entry in
                        iterationRow(entry, palette: p)
                    }
                }
            }
            ForEach(section.recentCollapsedEntries, id: \.id) { entry in
                iterationRow(entry, palette: p)
            }
        }
    }

    private func iterationRow(_ entry: GlThreadIterationEntry, palette p: NativePalette) -> some View {
        let badgeColor: Color = switch entry.tone {
        case "success": theme.swiftUIColor("state-done", fallback: .green)
        case "warning": theme.swiftUIColor("state-human", fallback: .orange)
        default: p.secondaryText
        }
        return HStack(spacing: 8) {
            Image(systemName: entry.tone == "success" ? "checkmark.circle.fill" : "clock.arrow.circlepath")
                .font(.system(size: 11))
                .foregroundStyle(badgeColor)
            Text(entry.title)
                .font(.system(size: 11.5, weight: .medium))
                .foregroundStyle(p.text)
                .lineLimit(1)
            if !entry.subtitle.isEmpty {
                Text("· \(entry.subtitle)")
                    .font(.system(size: 11).monospacedDigit())
                    .foregroundStyle(p.tertiaryText)
                    .lineLimit(1)
            }
            Spacer()
            if entry.hasIntegrityWarning {
                Image(systemName: "exclamationmark.shield.fill")
                    .font(.system(size: 11))
                    .foregroundStyle(theme.swiftUIColor("pill-blocked-fg", fallback: .red))
            }
            Text(entry.badge)
                .font(.system(size: 10.5, weight: .semibold))
                .foregroundStyle(badgeColor)
                .padding(.horizontal, 6)
                .padding(.vertical, 2)
                .background(badgeColor.opacity(0.12), in: Capsule())
        }
        .padding(.horizontal, 10)
        .padding(.vertical, 6)
        .background(p.surface.opacity(0.8), in: RoundedRectangle(cornerRadius: 7))
        .overlay(RoundedRectangle(cornerRadius: 7).stroke(p.border.opacity(0.7), lineWidth: 1))
    }
}

// MARK: - Verifier Brief Strip (Screen 2 Working)

private struct ChatGoalBriefStripView: View {
    @Environment(\.vesperTheme) private var theme
    let iterationNum: Int
    let brief: String

    var body: some View {
        let p = theme.palette
        let accent = theme.swiftUIColor("pill-human-fg", fallback: .purple)
        VStack(alignment: .leading, spacing: 4) {
            HStack(spacing: 6) {
                Image(systemName: "text.quote")
                    .font(.system(size: 10.5, weight: .semibold))
                    .foregroundStyle(accent)
                Text("Verifier brief for iteration \(iterationNum)")
                    .font(.system(size: 11, weight: .semibold))
                    .foregroundStyle(accent)
            }
            Text(brief)
                .font(.system(size: 12))
                .foregroundStyle(p.secondaryText)
                .textSelection(.enabled)
        }
        .padding(10)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(accent.opacity(0.06), in: RoundedRectangle(cornerRadius: 8))
        .overlay(RoundedRectangle(cornerRadius: 8).stroke(accent.opacity(0.25), lineWidth: 1))
    }
}

// MARK: - Screen 3 · Verifier Verdict Card

private struct ChatGoalVerdictCardView: View {
    @Environment(NativeScreenContext.self) private var context
    @Environment(\.vesperTheme) private var theme

    let chatId: String
    let goal: API.GoalRun
    let iteration: API.GoalIteration
    let personas: [API.Persona]

    @State private var editingBrief = false
    @State private var briefDraft = ""
    @State private var steerNote = ""
    @State private var showSteer = false
    @State private var busy = false
    @State private var errorMessage: String? = nil

    private var verifierName: String {
        if let pid = goal.verifierPersonaId?.value,
           let matched = personas.first(where: { $0.id == pid }) {
            return matched.name
        }
        return "Independent Verifier"
    }

    var body: some View {
        let p = theme.palette
        let accent = theme.swiftUIColor("pill-human-fg", fallback: .purple)
        let unapprovedFlags = iteration.integrityFlags.filter { !$0.approved }
        let countdownDate = goal.countdownUntil?.value.flatMap { APIDate.parse($0) }

        VStack(alignment: .leading, spacing: 10) {
            // Header
            HStack(spacing: 8) {
                WorkPersonaAvatarView(id: goal.verifierPersonaId?.value, handle: nil, name: verifierName, size: 22)
                VStack(alignment: .leading, spacing: 1) {
                    HStack(spacing: 6) {
                        Text(verifierName)
                            .font(.system(size: 12.5, weight: .semibold))
                            .foregroundStyle(p.text)
                        Text("Verifier · \(goal.verifierHarness)")
                            .font(.system(size: 10.5, weight: .medium))
                            .foregroundStyle(accent)
                            .padding(.horizontal, 6)
                            .padding(.vertical, 1.5)
                            .background(accent.opacity(0.12), in: Capsule())
                    }
                    Text("Iteration \(iteration.iterationNum) verdict · \(iteration.criteriaMetCount)/\(iteration.criteriaTotalCount) criteria met")
                        .font(.system(size: 11))
                        .foregroundStyle(p.secondaryText)
                }
                Spacer()
                if goal.status == "verdict_countdown", let target = countdownDate {
                    TimelineView(.periodic(from: .now, by: 1)) { ctx in
                        let rem = max(0, Int(ceil(target.timeIntervalSince(ctx.date))))
                        Text(glCountdownLabel(remainingSecs: Int64(rem)))
                            .font(.system(size: 11, weight: .semibold).monospacedDigit())
                            .foregroundStyle(accent)
                            .padding(.horizontal, 8)
                            .padding(.vertical, 3)
                            .background(accent.opacity(0.12), in: Capsule())
                    }
                } else {
                    Text("Awaiting approval")
                        .font(.system(size: 11, weight: .semibold))
                        .foregroundStyle(theme.swiftUIColor("state-human", fallback: .orange))
                        .padding(.horizontal, 8)
                        .padding(.vertical, 3)
                        .background(theme.swiftUIColor("pill-human-bg", fallback: Color.orange.opacity(0.14)), in: Capsule())
                }
            }

            // Per-criterion evidence list
            VStack(alignment: .leading, spacing: 5) {
                ForEach(goal.criteria, id: \.id) { crit in
                    HStack(alignment: .top, spacing: 7) {
                        Image(systemName: crit.status == "met" ? "checkmark.circle.fill" : (crit.status == "in_progress" ? "circle.dotted" : "xmark.circle.fill"))
                            .font(.system(size: 12))
                            .foregroundStyle(
                                crit.status == "met"
                                    ? theme.swiftUIColor("state-done", fallback: .green)
                                    : (crit.status == "in_progress" ? accent : theme.swiftUIColor("state-waiting", fallback: .orange))
                            )
                            .padding(.top, 1)
                        VStack(alignment: .leading, spacing: 2) {
                            Text(crit.text)
                                .font(.system(size: 12, weight: .medium))
                                .foregroundStyle(p.text)
                            if !crit.evidence.isEmpty {
                                Text(crit.evidence)
                                    .font(.system(size: 11))
                                    .foregroundStyle(p.secondaryText)
                            }
                        }
                    }
                }
            }

            // Red Integrity check banner (when flags present)
            if !unapprovedFlags.isEmpty {
                VStack(alignment: .leading, spacing: 4) {
                    HStack(spacing: 6) {
                        Image(systemName: "exclamationmark.shield.fill")
                            .font(.system(size: 12))
                        Text("Integrity check flagged \(unapprovedFlags.count) item\(unapprovedFlags.count == 1 ? "" : "s")")
                            .font(.system(size: 11.5, weight: .semibold))
                    }
                    .foregroundStyle(theme.swiftUIColor("pill-blocked-fg", fallback: .red))
                    ForEach(unapprovedFlags, id: \.path) { flag in
                        Text("• \(flag.path): \(flag.detail)")
                            .font(.system(size: 11))
                            .foregroundStyle(p.text)
                    }
                }
                .padding(9)
                .frame(maxWidth: .infinity, alignment: .leading)
                .background(theme.swiftUIColor("pill-blocked-bg", fallback: Color.red.opacity(0.12)), in: RoundedRectangle(cornerRadius: 7))
                .overlay(RoundedRectangle(cornerRadius: 7).stroke(theme.swiftUIColor("pill-blocked-fg", fallback: .red).opacity(0.35), lineWidth: 1))
            } else if !iteration.verdict.integrityAssessment.isEmpty {
                HStack(spacing: 6) {
                    Image(systemName: "checkmark.shield.fill")
                        .font(.system(size: 11))
                        .foregroundStyle(theme.swiftUIColor("state-done", fallback: .green))
                    Text("Integrity: \(iteration.verdict.integrityAssessment)")
                        .font(.system(size: 11))
                        .foregroundStyle(p.secondaryText)
                }
            }

            // Next brief
            VStack(alignment: .leading, spacing: 5) {
                Text("Next brief")
                    .font(.system(size: 10.5, weight: .semibold))
                    .foregroundStyle(p.tertiaryText)
                if editingBrief {
                    TextEditor(text: $briefDraft)
                        .font(.system(size: 11.5))
                        .frame(minHeight: 54, maxHeight: 100)
                        .padding(4)
                        .background(p.surface, in: RoundedRectangle(cornerRadius: 6))
                        .overlay(RoundedRectangle(cornerRadius: 6).stroke(p.accent.opacity(0.5), lineWidth: 1))
                } else {
                    Text(iteration.nextBrief.isEmpty ? "Continue advancing remaining criteria." : iteration.nextBrief)
                        .font(.system(size: 12))
                        .foregroundStyle(p.text)
                        .textSelection(.enabled)
                }
            }
            .padding(9)
            .frame(maxWidth: .infinity, alignment: .leading)
            .background(p.hover.opacity(0.65), in: RoundedRectangle(cornerRadius: 7))

            if showSteer {
                HStack(spacing: 6) {
                    TextField("Add a steering note for next iteration…", text: $steerNote)
                        .textFieldStyle(.roundedBorder)
                        .font(.system(size: 11.5))
                    Button("Send steer") {
                        Task { await sendSteer() }
                    }
                    .buttonStyle(.bordered)
                    .controlSize(.small)
                    .disabled(busy || steerNote.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
                }
            }

            if let errorMessage {
                Text(errorMessage)
                    .font(.system(size: 11))
                    .foregroundStyle(theme.swiftUIColor("pill-blocked-fg", fallback: .red))
            }

            // Action row
            HStack(spacing: 8) {
                Button(editingBrief ? "Continue with edited brief" : "Continue now") {
                    Task { await continueNow() }
                }
                .buttonStyle(.borderedProminent)
                .controlSize(.small)
                .disabled(busy)

                Button(editingBrief ? "Cancel edit" : "Edit brief") {
                    if !editingBrief {
                        briefDraft = iteration.nextBrief
                    }
                    editingBrief.toggle()
                }
                .buttonStyle(.bordered)
                .controlSize(.small)
                .disabled(busy)

                Button("Steer") { showSteer.toggle() }
                    .buttonStyle(.bordered)
                    .controlSize(.small)
                    .disabled(busy)

                Button("Accept as done") {
                    Task { await runAction(API.acceptGoalDone(goalId: goal.id)) }
                }
                .buttonStyle(.bordered)
                .controlSize(.small)
                .disabled(busy)

                Spacer()

                Button("Stop", role: .destructive) {
                    Task { await runAction(API.stopGoal(goalId: goal.id)) }
                }
                .buttonStyle(.bordered)
                .controlSize(.small)
                .disabled(busy)
            }
        }
        .padding(12)
        .background(p.surface, in: RoundedRectangle(cornerRadius: 10))
        .overlay(RoundedRectangle(cornerRadius: 10).stroke(accent.opacity(0.35), lineWidth: 1))
    }

    @MainActor
    private func continueNow() async {
        let edited: APINullable<String>? = editingBrief ? .value(briefDraft) : nil
        await runAction(API.continueGoal(goalId: goal.id, body: API.GoalContinueRequest(editedBrief: edited)))
        editingBrief = false
    }

    @MainActor
    private func sendSteer() async {
        let note = steerNote.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !note.isEmpty else { return }
        await runAction(API.steerGoal(goalId: goal.id, body: API.GoalSteerRequest(note: note)))
        steerNote = ""
        showSteer = false
    }

    @MainActor
    private func runAction<T: Sendable>(_ request: APIRequest<T>) async {
        busy = true
        errorMessage = nil
        defer { busy = false }
        errorMessage = await ChatGoalActions.apply(context, chatId: chatId, request: request)
    }
}

// MARK: - Screen 4 · Stalled / Paused → Needs You Card

private struct ChatGoalPausedCardView: View {
    @Environment(NativeScreenContext.self) private var context
    @Environment(\.vesperTheme) private var theme

    let chatId: String
    let goal: API.GoalRun
    let iterations: [API.GoalIteration]

    @State private var replyText = ""
    @State private var busy = false
    @State private var errorMessage: String? = nil

    var body: some View {
        let p = theme.palette
        let warn = theme.swiftUIColor("state-human", fallback: .orange)

        VStack(alignment: .leading, spacing: 10) {
            HStack(spacing: 8) {
                Image(systemName: "pause.circle.fill")
                    .font(.system(size: 16))
                    .foregroundStyle(warn)
                VStack(alignment: .leading, spacing: 1) {
                    Text("Goal paused · Needs you")
                        .font(.system(size: 13, weight: .semibold))
                        .foregroundStyle(p.text)
                    Text(goal.pauseReason.replacingOccurrences(of: "_", with: " ").capitalized)
                        .font(.system(size: 11))
                        .foregroundStyle(warn)
                }
                Spacer()
                Button("Accept as done") {
                    Task { await runAction(API.acceptGoalDone(goalId: goal.id)) }
                }
                .buttonStyle(.bordered)
                .controlSize(.small)
                .disabled(busy)
            }

            if !goal.pauseSummary.isEmpty {
                Text(goal.pauseSummary)
                    .font(.system(size: 12))
                    .foregroundStyle(p.text)
                    .textSelection(.enabled)
            }

            // What was tried
            let tried = iterations.suffix(3).filter { !$0.progress.completed.isEmpty || !$0.progress.checkpointNote.isEmpty }
            if !tried.isEmpty {
                VStack(alignment: .leading, spacing: 4) {
                    Text("What was tried")
                        .font(.system(size: 10.5, weight: .semibold))
                        .foregroundStyle(p.tertiaryText)
                    ForEach(tried, id: \.id) { it in
                        let summary = it.progress.checkpointNote.isEmpty
                            ? it.progress.completed.joined(separator: "; ")
                            : it.progress.checkpointNote
                        Text("• Iter \(it.iterationNum): \(summary)")
                            .font(.system(size: 11.5))
                            .foregroundStyle(p.secondaryText)
                    }
                }
                .padding(8)
                .frame(maxWidth: .infinity, alignment: .leading)
                .background(p.hover.opacity(0.6), in: RoundedRectangle(cornerRadius: 7))
            }

            // Recommended + secondary action chips
            if !goal.pauseOptions.isEmpty {
                VStack(alignment: .leading, spacing: 6) {
                    ForEach(goal.pauseOptions, id: \.id) { option in
                        HStack(spacing: 8) {
                            if option.recommended {
                                Button(option.label) {
                                    Task { await triggerOption(option) }
                                }
                                .buttonStyle(.borderedProminent)
                                .controlSize(.small)
                                .disabled(busy)
                            } else {
                                Button(option.label) {
                                    Task { await triggerOption(option) }
                                }
                                .buttonStyle(.bordered)
                                .controlSize(.small)
                                .disabled(busy)
                            }
                            if !option.detail.isEmpty {
                                Text(option.detail)
                                    .font(.system(size: 11))
                                    .foregroundStyle(p.secondaryText)
                            }
                            Spacer()
                        }
                    }
                }
            }

            // Free-text reply resumes the goal
            HStack(spacing: 8) {
                TextField("Or reply with guidance to resume this goal…", text: $replyText)
                    .textFieldStyle(.roundedBorder)
                    .font(.system(size: 12))
                    .onSubmit {
                        Task { await sendReply() }
                    }
                Button("Resume") {
                    Task { await sendReply() }
                }
                .buttonStyle(.borderedProminent)
                .controlSize(.small)
                .disabled(busy || replyText.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
            }

            if let errorMessage {
                Text(errorMessage)
                    .font(.system(size: 11))
                    .foregroundStyle(theme.swiftUIColor("pill-blocked-fg", fallback: .red))
            }
        }
        .padding(12)
        .background(p.surface, in: RoundedRectangle(cornerRadius: 10))
        .overlay(RoundedRectangle(cornerRadius: 10).stroke(warn.opacity(0.5), lineWidth: 1.2))
    }

    @MainActor
    private func triggerOption(_ option: API.GoalPauseOption) async {
        let req = API.GoalResolvePauseRequest(
            action: option.action,
            addIterations: option.action == "extend_budget" ? .value(4) : nil,
            addSpendUsd: option.action == "extend_budget" ? .value(10.0) : nil,
            addTokens: option.action == "extend_budget" ? .value(2_000_000) : nil,
            addWallClockSec: nil,
            criteria: nil,
            message: nil,
            path: option.path
        )
        await runAction(API.resolveGoalPause(goalId: goal.id, body: req))
    }

    @MainActor
    private func sendReply() async {
        let text = replyText.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !text.isEmpty else { return }
        let req = API.GoalResolvePauseRequest(
            action: "custom_reply",
            addIterations: nil,
            addSpendUsd: nil,
            addTokens: nil,
            addWallClockSec: nil,
            criteria: nil,
            message: .value(text),
            path: nil
        )
        await runAction(API.resolveGoalPause(goalId: goal.id, body: req))
        if errorMessage == nil {
            replyText = ""
        }
    }

    @MainActor
    private func runAction<T: Sendable>(_ request: APIRequest<T>) async {
        busy = true
        errorMessage = nil
        defer { busy = false }
        errorMessage = await ChatGoalActions.apply(context, chatId: chatId, request: request)
    }
}

// MARK: - Goal progress and completion

private struct ChatGoalResultView: View {
    let pastSection: GlThreadIterationSection
    @Environment(\.vesperTheme) private var theme

    let goal: API.GoalRun
    let iterations: [API.GoalIteration]
    let personas: [API.Persona]

    private var verifierName: String {
        if let pid = goal.verifierPersonaId?.value,
           let matched = personas.first(where: { $0.id == pid }) {
            return matched.name
        }
        return "Independent Verifier"
    }

    var body: some View {
        let p = theme.palette
        let green = theme.swiftUIColor("state-done", fallback: .green)
        let done = goal.status == "done"
        let met = goal.criteria.filter { $0.status == "met" }.count
        let status = switch goal.status {
        case "done": "Goal complete"
        case "running_worker": "Working on goal"
        case "running_verifier": "Verifying goal"
        default: "Goal · " + goal.status.replacingOccurrences(of: "_", with: " ")
        }
        ChatResultDisclosure(
            icon: done ? "checkmark.circle" : "target",
            title: status,
            subtitle: goal.title,
            trailing: goal.criteria.isEmpty ? nil : "\(met)/\(goal.criteria.count) criteria met",
            tint: done ? green : p.accent,
            trailingColor: done ? green : p.secondaryText
        ) {
            if done {
                completionDetails
            } else {
                Text(goal.title).fontWeight(.medium).foregroundStyle(p.text)
            }
            if pastSection.groupedOlderLabel != nil || !pastSection.recentCollapsedEntries.isEmpty {
                ChatGoalPastIterationsView(section: pastSection)
            }

            if goal.status == "running_worker",
               let currentIter = iterations.last(where: { $0.iterationNum == goal.currentIteration }),
               !currentIter.briefIn.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
                ChatGoalBriefStripView(
                    iterationNum: currentIter.iterationNum,
                    brief: currentIter.briefIn
                )
            }
            VStack(alignment: .leading, spacing: 4) {
                ForEach(goal.criteria, id: \.id) { crit in
                    HStack(alignment: .top, spacing: 6) {
                        Image(systemName: crit.status == "met" ? "checkmark.circle.fill" : "circle")
                            .accessibilityLabel(crit.status.replacingOccurrences(of: "_", with: " "))
                            .font(.system(size: 11))
                            .foregroundStyle(crit.status == "met" ? green : p.secondaryText)
                            .padding(.top, 2)
                        VStack(alignment: .leading, spacing: 1) {
                            Text(crit.text)
                                .font(.system(size: 11.5, weight: .medium))
                                .foregroundStyle(p.text)
                            if !crit.evidence.isEmpty {
                                Text(crit.evidence)
                                    .font(.system(size: 10.5))
                                    .foregroundStyle(p.secondaryText)
                            }
                        }
                    }
                }
            }
        }
    }

    private var completionDetails: some View {
        let p = theme.palette
        let green = theme.swiftUIColor("state-done", fallback: .green)
        let totalTokens = Int64(goal.tokensUsedWorker + goal.tokensUsedVerifier)
        let totalSpend = goal.spendUsdWorker + goal.spendUsdVerifier
        let integrityNote = iterations.last?.verdict.integrityAssessment ?? "Integrity check clean."

        return VStack(alignment: .leading, spacing: 10) {
            HStack(spacing: 8) {
                Image(systemName: "checkmark.seal.fill")
                    .font(.system(size: 16))
                    .foregroundStyle(green)
                VStack(alignment: .leading, spacing: 1) {
                    Text("Goal complete · \(goal.title)")
                        .font(.system(size: 13, weight: .semibold))
                        .foregroundStyle(p.text)
                    Text("Signed off by \(verifierName) (\(goal.verifierHarness)) · \(integrityNote)")
                        .font(.system(size: 11))
                        .foregroundStyle(p.secondaryText)
                }
                Spacer()
                Text("Verifier signed off")
                    .font(.system(size: 10.5, weight: .semibold))
                    .foregroundStyle(green)
                    .padding(.horizontal, 8)
                    .padding(.vertical, 3)
                    .background(green.opacity(0.14), in: Capsule())
            }

            // 4 run-total KPI tiles
            HStack(spacing: 8) {
                kpiTile(label: "Iterations", value: "\(goal.currentIteration)", palette: p)
                kpiTile(label: "Total tokens", value: glFormatTokens(tokens: totalTokens), palette: p)
                kpiTile(label: "Total spend", value: glFormatSpend(usd: totalSpend), palette: p)
                kpiTile(label: "Wall clock", value: glFormatDuration(secs: Int64(goal.elapsedWallSec)), palette: p)
            }
        }
    }

    private func kpiTile(label: String, value: String, palette p: NativePalette) -> some View {
        VStack(alignment: .leading, spacing: 2) {
            Text(label)
                .font(.system(size: 10, weight: .medium))
                .foregroundStyle(p.tertiaryText)
            Text(value)
                .font(.system(size: 13, weight: .semibold).monospacedDigit())
                .foregroundStyle(p.text)
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .padding(.horizontal, 9)
        .padding(.vertical, 7)
        .background(p.hover.opacity(0.65), in: RoundedRectangle(cornerRadius: 7))
    }
}

// MARK: - Screens 1b & 1c · Inline Persona Goal Proposal Cards

private struct ChatGoalProposalCardView: View {
    @Environment(NativeScreenContext.self) private var context
    @Environment(\.vesperTheme) private var theme

    let chatId: String
    let proposal: API.GoalProposal
    let defaultVerifier: API.GoalVerifierChoice
    let personas: [API.Persona]
    let onOpenEditor: () -> Void

    @State private var busy = false
    @State private var errorMessage: String? = nil

    private var proposerName: String {
        if let pid = proposal.proposedByPersonaId?.value,
           let matched = personas.first(where: { $0.id == pid }) {
            return matched.name
        }
        return "Assistant"
    }

    private var seed: GoalContractDraftSeed {
        GoalContractDraftSeed.fromProposal(proposal, defaultVerifier: defaultVerifier)
    }

    var body: some View {
        let p = theme.palette
        let accent = theme.swiftUIColor("pill-human-fg", fallback: .purple)
        let isContract = proposal.mode == "contract"

        VStack(alignment: .leading, spacing: 9) {
            HStack(spacing: 8) {
                Image(systemName: "scope")
                    .font(.system(size: 13, weight: .semibold))
                    .foregroundStyle(accent)
                Text(isContract ? "Goal contract · Drafted by \(proposerName)" : "Goal run suggested")
                    .font(.system(size: 12.5, weight: .semibold))
                    .foregroundStyle(p.text)
                Spacer()
                if case .string(let est) = proposal.estimate["summary"], !est.isEmpty {
                    Text(est)
                        .font(.system(size: 10.5, weight: .medium))
                        .foregroundStyle(p.secondaryText)
                        .padding(.horizontal, 7)
                        .padding(.vertical, 2)
                        .background(p.hover, in: Capsule())
                }
            }

            if !seed.title.isEmpty {
                Text(seed.title)
                    .font(.system(size: 12.5, weight: .medium))
                    .foregroundStyle(p.text)
            }

            if !proposal.rationaleBullets.isEmpty {
                VStack(alignment: .leading, spacing: 3) {
                    ForEach(proposal.rationaleBullets, id: \.self) { bullet in
                        Text("• \(bullet)")
                            .font(.system(size: 11.5))
                            .foregroundStyle(p.secondaryText)
                    }
                }
            }

            if isContract && !seed.criteria.isEmpty {
                VStack(alignment: .leading, spacing: 4) {
                    ForEach(seed.criteria) { crit in
                        HStack(spacing: 6) {
                            Image(systemName: "circle")
                                .font(.system(size: 9))
                                .foregroundStyle(p.tertiaryText)
                            Text(crit.text)
                                .font(.system(size: 11.5))
                                .foregroundStyle(p.text)
                            Spacer()
                            Text(crit.source)
                                .font(.system(size: 9.5, weight: .medium))
                                .foregroundStyle(p.tertiaryText)
                                .padding(.horizontal, 5)
                                .padding(.vertical, 1.5)
                                .background(p.hover, in: Capsule())
                        }
                    }
                }
                .padding(8)
                .background(p.hover.opacity(0.55), in: RoundedRectangle(cornerRadius: 7))
            }

            if let errorMessage {
                Text(errorMessage)
                    .font(.system(size: 11))
                    .foregroundStyle(theme.swiftUIColor("pill-blocked-fg", fallback: .red))
            }

            HStack(spacing: 8) {
                if isContract {
                    Button("Start goal") {
                        Task { await startContractDirectly() }
                    }
                    .buttonStyle(.borderedProminent)
                    .controlSize(.small)
                    .disabled(busy)

                    Button("Edit") {
                        onOpenEditor()
                    }
                    .buttonStyle(.bordered)
                    .controlSize(.small)
                    .disabled(busy)

                    Button("Not now") {
                        Task { await dismissProposal(suppressFuture: false) }
                    }
                    .buttonStyle(.bordered)
                    .controlSize(.small)
                    .disabled(busy)
                } else {
                    Button("Set up goal") {
                        onOpenEditor()
                    }
                    .buttonStyle(.borderedProminent)
                    .controlSize(.small)
                    .disabled(busy)

                    Button("Just one turn") {
                        Task { await dismissProposal(suppressFuture: false) }
                    }
                    .buttonStyle(.bordered)
                    .controlSize(.small)
                    .disabled(busy)

                    Spacer()

                    Button("Don’t suggest in this chat") {
                        Task { await dismissProposal(suppressFuture: true) }
                    }
                    .buttonStyle(.plain)
                    .font(.system(size: 11))
                    .foregroundStyle(p.tertiaryText)
                    .disabled(busy)
                }
            }
        }
        .padding(12)
        .background(p.surface, in: RoundedRectangle(cornerRadius: 10))
        .overlay(RoundedRectangle(cornerRadius: 10).stroke(accent.opacity(0.35), lineWidth: 1))
    }

    @MainActor
    private func startContractDirectly() async {
        busy = true
        errorMessage = nil
        defer { busy = false }
        let s = seed
        let body = API.GoalRunCreateRequest(
            autoContinueSec: .value(s.autoContinueSec),
            criteria: s.criteria.map {
                API.GoalCriterion(evidence: "", id: $0.id, source: $0.source, status: "pending", text: $0.text)
            },
            maxIterations: .value(s.maxIterations),
            maxSpendUsd: .value(s.maxSpendUsd),
            maxTokens: .value(Int(s.maxTokensMillions * 1_000_000)),
            maxWallClockSec: .value(Int(s.maxWallClockHours * 3600)),
            originalPrompt: s.originalPrompt.isEmpty ? s.title : s.originalPrompt,
            proposalId: .value(proposal.id),
            protectedPaths: .value(s.protectedPaths),
            stallThreshold: nil,
            title: s.title.isEmpty ? "Goal run" : s.title,
            verifierEffort: .value(s.verifierEffort),
            verifierHarness: s.verifierHarness.isEmpty ? nil : .value(s.verifierHarness),
            verifierModel: s.verifierModel.isEmpty ? nil : .value(s.verifierModel),
            verifierPersonaId: s.verifierPersonaId.map { .value($0) }
        )
        errorMessage = await ChatGoalActions.apply(
            context,
            chatId: chatId,
            request: API.createChatGoal(id: chatId, body: body)
        )
    }

    @MainActor
    private func dismissProposal(suppressFuture: Bool) async {
        busy = true
        errorMessage = nil
        defer { busy = false }
        errorMessage = await ChatGoalActions.apply(
            context,
            chatId: chatId,
            request: API.dismissGoalProposal(
                proposalId: proposal.id,
                body: API.GoalProposalDismissRequest(suppressFuture: suppressFuture)
            )
        )
    }
}

// MARK: - Context Dock Goal Inspector Tab (Screens 2–5)

struct ChatGoalInspectorView: View {
    @Environment(NativeScreenContext.self) private var context
    @Environment(\.vesperTheme) private var theme

    let chatId: String
    @State private var rewindingIter: Int? = nil
    @State private var errorMessage: String? = nil

    var body: some View {
        let p = theme.palette
        let state = context.chatGoalState(chatId)
        ScrollView {
            VStack(alignment: .leading, spacing: 14) {
                if let goal = state?.goal {
                    let iterations = state?.iterations ?? []
                    let gauges = glBuildBudgetGauges(input: GlBudgetInput(
                        currentIteration: Int32(goal.currentIteration),
                        maxIterations: Int32(goal.maxIterations),
                        tokensUsed: Int64(goal.tokensUsedWorker + goal.tokensUsedVerifier),
                        maxTokens: Int64(goal.maxTokens),
                        spendUsd: goal.spendUsdWorker + goal.spendUsdVerifier,
                        maxSpendUsd: goal.maxSpendUsd,
                        elapsedWallSec: Int32(goal.elapsedWallSec),
                        maxWallClockSec: Int32(goal.maxWallClockSec)
                    ))

                    // Title & verifier
                    VStack(alignment: .leading, spacing: 4) {
                        Text(goal.title)
                            .font(.system(size: 13.5, weight: .semibold))
                            .foregroundStyle(p.text)
                        Text("Verifier: \(goal.verifierHarness)\(goal.verifierModel.isEmpty ? "" : " · \(goal.verifierModel)") · effort \(goal.verifierEffort)")
                            .font(.system(size: 11))
                            .foregroundStyle(p.secondaryText)
                    }

                    // Criteria + evidence
                    inspectorSection("Criteria", palette: p) {
                        VStack(alignment: .leading, spacing: 6) {
                            ForEach(goal.criteria, id: \.id) { crit in
                                HStack(alignment: .top, spacing: 6) {
                                    Image(systemName: crit.status == "met" ? "checkmark.circle.fill" : "circle")
                                        .font(.system(size: 11.5))
                                        .foregroundStyle(
                                            crit.status == "met"
                                                ? theme.swiftUIColor("state-done", fallback: .green)
                                                : p.tertiaryText
                                        )
                                        .padding(.top, 2)
                                    VStack(alignment: .leading, spacing: 2) {
                                        Text(crit.text)
                                            .font(.system(size: 11.5, weight: .medium))
                                            .foregroundStyle(p.text)
                                        if !crit.evidence.isEmpty {
                                            Text(crit.evidence)
                                                .font(.system(size: 10.5))
                                                .foregroundStyle(p.secondaryText)
                                        }
                                    }
                                }
                            }
                        }
                    }

                    // Budgets
                    inspectorSection("Budgets", palette: p) {
                        VStack(alignment: .leading, spacing: 8) {
                            ForEach(gauges, id: \.id) { gauge in
                                let barColor: Color = switch gauge.tone {
                                case "danger": theme.swiftUIColor("pill-blocked-fg", fallback: .red)
                                case "warning": theme.swiftUIColor("state-human", fallback: .orange)
                                default: p.accent
                                }
                                VStack(alignment: .leading, spacing: 3) {
                                    HStack {
                                        Text(gauge.label)
                                            .font(.system(size: 11, weight: .medium))
                                            .foregroundStyle(p.secondaryText)
                                        Spacer()
                                        Text("\(gauge.usedLabel) / \(gauge.limitLabel)")
                                            .font(.system(size: 11).monospacedDigit())
                                            .foregroundStyle(p.text)
                                    }
                                    GeometryReader { geo in
                                        ZStack(alignment: .leading) {
                                            RoundedRectangle(cornerRadius: 3)
                                                .fill(p.border.opacity(0.6))
                                            RoundedRectangle(cornerRadius: 3)
                                                .fill(barColor)
                                                .frame(width: max(2, geo.size.width * gauge.fraction))
                                        }
                                    }
                                    .frame(height: 5)
                                }
                            }
                        }
                    }

                    // Iterations & Checkpoints
                    if !iterations.isEmpty {
                        inspectorSection("Iterations & Checkpoints", palette: p) {
                            VStack(alignment: .leading, spacing: 6) {
                                ForEach(iterations, id: \.id) { it in
                                    HStack(spacing: 8) {
                                        VStack(alignment: .leading, spacing: 2) {
                                            Text("Iter \(it.iterationNum) · \(it.criteriaMetCount)/\(it.criteriaTotalCount) met")
                                                .font(.system(size: 11.5, weight: .semibold))
                                                .foregroundStyle(p.text)
                                            let sha = it.checkpointSha.isEmpty ? "no checkpoint" : String(it.checkpointSha.prefix(8))
                                            Text("\(sha) · \(glFormatTokens(tokens: Int64(it.workerTokens + it.verifierTokens))) tok · \(glFormatDuration(secs: Int64(it.durationSec)))")
                                                .font(.system(size: 10.5).monospacedDigit())
                                                .foregroundStyle(p.tertiaryText)
                                        }
                                        Spacer()
                                        if it.rewoundAt?.value != nil {
                                            Text("Rewound")
                                                .font(.system(size: 10, weight: .medium))
                                                .foregroundStyle(p.tertiaryText)
                                        } else if !it.checkpointSha.isEmpty && glIsActiveStatus(status: goal.status) {
                                            Button("Rewind") {
                                                Task { await rewind(goalId: goal.id, to: it.iterationNum) }
                                            }
                                            .buttonStyle(.bordered)
                                            .controlSize(.mini)
                                            .disabled(rewindingIter != nil)
                                        }
                                    }
                                    .padding(7)
                                    .background(p.hover.opacity(0.5), in: RoundedRectangle(cornerRadius: 6))
                                }
                            }
                        }
                    }

                    if let errorMessage {
                        Text(errorMessage)
                            .font(.system(size: 11))
                            .foregroundStyle(theme.swiftUIColor("pill-blocked-fg", fallback: .red))
                    }
                } else {
                    Text("No active Goal in this chat yet. Click the Goal button in the composer to set one.")
                        .font(.system(size: 12))
                        .foregroundStyle(p.secondaryText)
                        .padding(.top, 12)
                }
            }
            .padding(14)
        }
        .observingChatGoal(chatId: chatId)
    }

    private func inspectorSection<Content: View>(
        _ title: String,
        palette p: NativePalette,
        @ViewBuilder content: () -> Content
    ) -> some View {
        VStack(alignment: .leading, spacing: 6) {
            Text(title)
                .font(.system(size: 10.5, weight: .semibold))
                .foregroundStyle(p.tertiaryText)
                .textCase(.uppercase)
            content()
        }
    }

    @MainActor
    private func rewind(goalId: String, to iterationNum: Int) async {
        rewindingIter = iterationNum
        errorMessage = nil
        defer { rewindingIter = nil }
        errorMessage = await ChatGoalActions.apply(
            context,
            chatId: chatId,
            request: API.rewindGoal(goalId: goalId, body: API.GoalRewindRequest(iterationNum: iterationNum))
        )
    }
}
