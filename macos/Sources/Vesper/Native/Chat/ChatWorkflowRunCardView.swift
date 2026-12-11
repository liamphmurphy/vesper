import SwiftUI
import VesperCore

// MARK: - Pinned Active Workflow Status Strip (Top of Persona Chat)

struct ChatActiveWorkflowBannerView: View {
    @Environment(NativeScreenContext.self) private var context
    @Environment(\.vesperTheme) private var theme

    let run: API.WorkflowRun
    let onJumpToRun: () -> Void

    var body: some View {
        let p = theme.palette
        let progress = WorkflowsLogic.runProgress(for: run)
        let isWaiting = run.state == .waiting
        let accentColor = isWaiting
            ? theme.swiftUIColor("state-human", fallback: .orange)
            : theme.swiftUIColor("state-progress", fallback: .yellow)
        let labelColor = isWaiting
            ? theme.swiftUIColor("pill-human-fg", fallback: accentColor)
            : accentColor
        let secondaryBg = theme.swiftUIColor("btn-secondary-bg", fallback: p.surface)
        let borderStrong = theme.swiftUIColor("border-strong", fallback: p.border)
        let humanBg = theme.swiftUIColor("pill-human-bg", fallback: accentColor.opacity(0.16))

        HStack(spacing: 10) {
            // Pulsing-style double-ring indicator
            ZStack {
                Circle()
                    .fill(accentColor.opacity(0.18))
                    .frame(width: 14, height: 14)
                Circle()
                    .fill(accentColor)
                    .frame(width: 7, height: 7)
            }

            HStack(spacing: 6) {
                Text(isWaiting ? "Approval needed" : "Workflow running")
                    .font(.system(size: 12, weight: .semibold))
                    .foregroundStyle(labelColor)
                    .lineLimit(1)

                Text(run.name)
                    .font(.system(size: 12, weight: .medium))
                    .foregroundStyle(p.text)
                    .lineLimit(1)

                if progress.totalCount > 0 {
                    let stepName = progress.activeItem?.node.title
                    let suffix = stepName.map { "· Step \(progress.currentStepNumber)/\(progress.totalCount): \($0)" }
                        ?? "· Step \(progress.currentStepNumber)/\(progress.totalCount)"
                    Text(suffix)
                        .font(.system(size: 11.5))
                        .foregroundStyle(p.tertiaryText)
                        .lineLimit(1)
                }
            }

            Spacer(minLength: 8)

            if !progress.items.isEmpty {
                WorkflowSegmentedProgressBar(items: progress.items)
            }

            Button {
                onJumpToRun()
            } label: {
                Text(isWaiting ? "Jump to gate ↓" : "Jump to run ↓")
                    .font(.system(size: 11.5, weight: .semibold))
                    .foregroundStyle(isWaiting ? labelColor : theme.swiftUIColor("text-2", fallback: p.text))
                    .padding(.horizontal, 10)
                    .padding(.vertical, 5)
                    .background(isWaiting ? humanBg : secondaryBg, in: RoundedRectangle(cornerRadius: 6))
                    .overlay(
                        RoundedRectangle(cornerRadius: 6)
                            .stroke(isWaiting ? accentColor.opacity(0.55) : borderStrong, lineWidth: 1)
                    )
            }
            .buttonStyle(.plain)

            Button {
                context.navigate("/workflows/runs/\(run.id)")
            } label: {
                Text("Open run ↗")
                    .font(.system(size: 11.5))
                    .foregroundStyle(theme.swiftUIColor("text-2", fallback: p.text))
                    .padding(.horizontal, 10)
                    .padding(.vertical, 5)
                    .background(secondaryBg, in: RoundedRectangle(cornerRadius: 6))
                    .overlay(RoundedRectangle(cornerRadius: 6).stroke(borderStrong, lineWidth: 1))
            }
            .buttonStyle(.plain)
        }
        .padding(.leading, 18)
        .padding(.trailing, 16)
        .frame(height: 40)
        .background(p.surface)
        .overlay(alignment: .leading) {
            Rectangle()
                .fill(accentColor)
                .frame(width: 3)
        }
        .overlay(alignment: .bottom) {
            Rectangle()
                .fill(p.border)
                .frame(height: 1)
        }
    }
}

// MARK: - Inline Chat Workflow Run Card (Launch, Live Progress, Raised Approval Gate, Completed)

struct ChatWorkflowRunCardView: View {
    @Environment(NativeScreenContext.self) private var context
    @Environment(\.vesperTheme) private var theme

    let chatId: String
    var messageId: String? = nil
    var card: ChatWorkflowRunCard? = nil
    var runs: [API.WorkflowRun] = []
    /// Directly bound run (used for runs started via `/workflow` with no message card).
    var directRun: API.WorkflowRun? = nil

    @State private var isStarting = false
    @State private var isMutating = false
    @State private var gateNote = ""
    @State private var errorMessage: String?
    @State private var expandedSourceIds: Set<String> = []

    private static let workflowsRequest = API.listWorkflows()

    private var matchingRun: API.WorkflowRun? {
        if let directRun { return directRun }
        guard let card, let messageId, !messageId.isEmpty else { return nil }
        return runs.first(where: { $0.workflowId == card.workflowID && $0.messageId == messageId })
    }

    private var workflowIdForEdit: String? {
        if let wfId = matchingRun?.workflowId, !wfId.isEmpty { return wfId }
        if let wfId = card?.workflowID, !wfId.isEmpty { return wfId }
        return nil
    }

    private func resolvedWorkflowName(workflows: [API.Workflow]) -> String {
        if let run = matchingRun, !run.name.isEmpty { return run.name }
        if let wfId = card?.workflowID,
           let wf = workflows.first(where: { $0.id == wfId }), !wf.name.isEmpty {
            return wf.name
        }
        return "Workflow"
    }

    var body: some View {
        let workflows = context.store.entry(Self.workflowsRequest).data?.workflows ?? []
        let name = resolvedWorkflowName(workflows: workflows)

        Group {
            if let run = matchingRun {
                let progress = WorkflowsLogic.runProgress(for: run)
                if run.state == .waiting,
                   let gate = progress.waitingGateNode,
                   let step = progress.waitingGateStep {
                    raisedGateCard(run: run, name: name, progress: progress, gate: gate, step: step)
                } else if run.state == .running {
                    runningCard(run: run, name: name, progress: progress)
                } else {
                    settledCard(run: run, name: name, progress: progress)
                }
            } else if let card {
                launchCard(card: card, name: name)
            }
        }
        .task { context.store.load(Self.workflowsRequest) }
    }

    // MARK: - 1. Launch Card (Pre-start)

    private func launchCard(card: ChatWorkflowRunCard, name: String) -> some View {
        let p = theme.palette
        let sunken = theme.swiftUIColor("surface-sunken", fallback: p.surface)
        let accentSoft = theme.swiftUIColor("accent-soft", fallback: p.accent.opacity(0.16))

        return VStack(alignment: .leading, spacing: 10) {
            HStack(spacing: 8) {
                RoundedRectangle(cornerRadius: 5)
                    .fill(accentSoft)
                    .frame(width: 22, height: 22)
                    .overlay {
                        Image(systemName: "flowchart")
                            .font(.system(size: 11, weight: .semibold))
                            .foregroundStyle(p.accent)
                    }
                Text(name)
                    .font(.system(size: 13, weight: .semibold))
                    .foregroundStyle(p.text)
                Spacer(minLength: 8)
            }

            if !card.input.isEmpty {
                Text(card.input)
                    .font(.system(size: theme.pointSize(.small)))
                    .foregroundStyle(p.secondaryText)
                    .lineLimit(4)
            }

            HStack(spacing: 8) {
                Button {
                    startWorkflow(card: card)
                } label: {
                    Label(isStarting ? "Starting…" : "Start workflow", systemImage: "play.fill")
                }
                .buttonStyle(.vesper(.primary))
                .disabled(isStarting)

                Button("Edit workflow") {
                    context.navigate("/workflows/\(card.workflowID)")
                }
                .buttonStyle(.vesper())
            }

            errorBanner
        }
        .padding(14)
        .background(sunken, in: RoundedRectangle(cornerRadius: 10))
        .overlay(RoundedRectangle(cornerRadius: 10).stroke(p.border, lineWidth: 1))
    }

    // MARK: - 2. Live Running Card (Matches Mockup 1 — Compact Progress State)

    private func runningCard(run: API.WorkflowRun, name: String, progress: WorkflowRunProgress) -> some View {
        let p = theme.palette
        let sunken = theme.swiftUIColor("surface-sunken", fallback: p.surface)
        let accentSoft = theme.swiftUIColor("accent-soft", fallback: p.accent.opacity(0.16))
        let subtleBorder = theme.swiftUIColor("border-subtle", fallback: p.border)
        let secondaryBg = theme.swiftUIColor("btn-secondary-bg", fallback: p.surface)
        let borderStrong = theme.swiftUIColor("border-strong", fallback: p.border)
        let blocked = theme.swiftUIColor("state-blocked", fallback: .red)
        let blockedBg = theme.swiftUIColor("pill-blocked-bg", fallback: blocked.opacity(0.14))
        let blockedFg = theme.swiftUIColor("pill-blocked-fg", fallback: blocked)

        let stepCaption: String = {
            if let active = progress.activeItem {
                if let note = active.step?.note, !note.isEmpty { return note }
                if let prompt = active.node.config.prompt, !prompt.isEmpty {
                    let firstLine = prompt.split(separator: "\n", maxSplits: 1).first.map(String.init) ?? prompt
                    return "\(active.node.title): \(firstLine)"
                }
                return "Running \(active.node.title)…"
            }
            return "Advancing workflow steps…"
        }()

        return VStack(alignment: .leading, spacing: 12) {
            HStack(spacing: 8) {
                RoundedRectangle(cornerRadius: 5)
                    .fill(accentSoft)
                    .frame(width: 22, height: 22)
                    .overlay {
                        Image(systemName: "flowchart")
                            .font(.system(size: 11, weight: .semibold))
                            .foregroundStyle(p.accent)
                    }

                Text(name)
                    .font(.system(size: 13, weight: .semibold))
                    .foregroundStyle(p.text)
                    .lineLimit(1)

                if progress.totalCount > 0 {
                    TimelineView(.periodic(from: .now, by: 1)) { ctx in
                        let liveProgress = WorkflowsLogic.runProgress(for: run, now: ctx.date)
                        let elapsed = liveProgress.elapsedSeconds.map { " · \(WorkflowsLogic.formatElapsed($0))" } ?? ""
                        Text("Step \(liveProgress.currentStepNumber) of \(liveProgress.totalCount)\(elapsed)")
                            .font(.system(size: 11.5, design: .monospaced))
                            .foregroundStyle(p.tertiaryText)
                            .lineLimit(1)
                    }
                }

                Spacer(minLength: 8)

                WorkflowStatusPill(state: .running)
            }

            if !progress.items.isEmpty {
                WorkflowHorizontalStepperView(items: progress.items)
            }

            Rectangle()
                .fill(subtleBorder)
                .frame(height: 1)

            HStack(spacing: 8) {
                Text(stepCaption)
                    .font(.system(size: 11.5))
                    .foregroundStyle(p.secondaryText)
                    .lineLimit(1)

                Spacer(minLength: 8)

                Button {
                    context.navigate("/workflows/runs/\(run.id)")
                } label: {
                    Text("Open run")
                        .font(.system(size: 11))
                        .foregroundStyle(theme.swiftUIColor("text-2", fallback: p.text))
                        .padding(.horizontal, 10)
                        .padding(.vertical, 5)
                        .background(secondaryBg, in: RoundedRectangle(cornerRadius: 6))
                        .overlay(RoundedRectangle(cornerRadius: 6).stroke(borderStrong, lineWidth: 1))
                }
                .buttonStyle(.plain)

                Button {
                    Task { await stopRun(run.id) }
                } label: {
                    Text(isMutating ? "Stopping…" : "Stop")
                        .font(.system(size: 11, weight: .semibold))
                        .foregroundStyle(blockedFg)
                        .padding(.horizontal, 10)
                        .padding(.vertical, 5)
                        .background(blockedBg, in: RoundedRectangle(cornerRadius: 6))
                        .overlay(RoundedRectangle(cornerRadius: 6).stroke(blocked.opacity(0.4), lineWidth: 1))
                }
                .buttonStyle(.plain)
                .disabled(isMutating)
            }

            errorBanner
        }
        .padding(14)
        .background(sunken, in: RoundedRectangle(cornerRadius: 10))
        .overlay(RoundedRectangle(cornerRadius: 10).stroke(p.border, lineWidth: 1))
    }

    // MARK: - 3. Raised Inline Approval Gate Card (Matches Mockup 1)

    private func raisedGateCard(
        run: API.WorkflowRun,
        name: String,
        progress: WorkflowRunProgress,
        gate: API.WorkflowNode,
        step: API.WorkflowStep
    ) -> some View {
        let p = theme.palette
        let human = theme.swiftUIColor("state-human", fallback: .orange)
        let humanBg = theme.swiftUIColor("pill-human-bg", fallback: human.opacity(0.16))
        let approveFg = theme.swiftUIColor("approve-fg", fallback: Color.black)
        let borderStrong = theme.swiftUIColor("border-strong", fallback: p.border)
        let secondaryBg = theme.swiftUIColor("btn-secondary-bg", fallback: p.surface)
        let secondaryBorder = theme.swiftUIColor("btn-secondary-border", fallback: p.border)
        let panelBg = theme.swiftUIColor("bg-panel", fallback: p.background)
        let blocked = theme.swiftUIColor("state-blocked", fallback: .red)
        let blockedBg = theme.swiftUIColor("pill-blocked-bg", fallback: blocked.opacity(0.14))
        let blockedFg = theme.swiftUIColor("pill-blocked-fg", fallback: blocked)

        let canChanges = WorkflowsLogic.canRequestChanges(gate: gate, attempt: step.attempt)
        let gateImgs = WorkflowsLogic.gateImages(run: run, gate: gate, step: step)
        let sourceIds = WorkflowsLogic.gateSources(in: run.graph, gate: gate)
        let firstSourceStep = sourceIds.compactMap { srcId in
            run.steps.first(where: { $0.nodeId == srcId && !$0.output.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty })
        }.first
        let firstSourceTitle = firstSourceStep.flatMap { st in
            run.graph.nodes.first(where: { $0.id == st.nodeId })?.title
        }
        let approveLabel = progress.nextOnApproveIsSave ? "Approve & Save" : "Approve"
        let nextCaption = progress.nextOnApproveTitle.map { "On approve → \($0)" }

        return VStack(alignment: .leading, spacing: 0) {
            // Amber Header Band
            HStack(spacing: 8) {
                RoundedRectangle(cornerRadius: 5)
                    .fill(humanBg)
                    .frame(width: 22, height: 22)
                    .overlay(RoundedRectangle(cornerRadius: 5).stroke(human.opacity(0.45), lineWidth: 1))
                    .overlay {
                        Image(systemName: "flowchart")
                            .font(.system(size: 11, weight: .semibold))
                            .foregroundStyle(human)
                    }

                Text(name)
                    .font(.system(size: 13.5, weight: .semibold))
                    .foregroundStyle(p.text)
                    .lineLimit(1)

                Text("Attempt \(step.attempt)")
                    .font(.system(size: 10.5))
                    .foregroundStyle(p.secondaryText)
                    .padding(.horizontal, 9)
                    .padding(.vertical, 3)
                    .background(p.border, in: Capsule())

                Spacer(minLength: 8)

                WorkflowStatusPill(state: .waiting)
            }
            .padding(.horizontal, 14)
            .padding(.vertical, 11)
            .background(human.opacity(0.10))

            Rectangle()
                .fill(borderStrong)
                .frame(height: 1)

            // Body
            VStack(alignment: .leading, spacing: 14) {
                if !progress.items.isEmpty {
                    WorkflowHorizontalStepperView(items: progress.items)
                }

                // Inline Artifact Preview Container (when images exist)
                if !gateImgs.isEmpty {
                    WorkflowArtifactPreviewCardView(
                        run: run,
                        images: gateImgs,
                        headerTitle: "GENERATED ARTIFACTS",
                        passedCheckTitle: progress.passedGateCheckTitle,
                        failedCheckTitle: progress.failedGateCheck?.title,
                        upstreamSummaryTitle: firstSourceTitle,
                        upstreamSummaryText: firstSourceStep?.output,
                        nextActionCaption: nextCaption,
                        primaryPreviewLabel: "Quick Look",
                        thumbnailSize: CGSize(width: 224, height: 158)
                    )
                } else {
                    // Text-only upstream outputs when no images were generated
                    ForEach(sourceIds, id: \.self) { srcId in
                        if let srcStep = run.steps.first(where: { $0.nodeId == srcId }),
                           !srcStep.output.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
                            let srcTitle = run.graph.nodes.first(where: { $0.id == srcId })?.title ?? srcId
                            DisclosureGroup(
                                isExpanded: Binding(
                                    get: { expandedSourceIds.contains(srcId) },
                                    set: { isOpen in
                                        if isOpen { expandedSourceIds.insert(srcId) } else { expandedSourceIds.remove(srcId) }
                                    }
                                )
                            ) {
                                MarkdownView(markdown: srcStep.output)
                                    .padding(.top, 6)
                            } label: {
                                Text(srcTitle)
                                    .font(.system(size: 12, weight: .semibold))
                                    .foregroundStyle(theme.swiftUIColor("text-2", fallback: p.text))
                            }
                            .padding(10)
                            .background(theme.swiftUIColor("surface-sunken", fallback: p.background), in: RoundedRectangle(cornerRadius: 8))
                            .overlay(RoundedRectangle(cornerRadius: 8).stroke(p.border, lineWidth: 1))
                        }
                    }
                }

                // Gate Prompt
                let promptText: String = {
                    if let prompt = gate.config.prompt, !prompt.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
                        return prompt
                    }
                    if let next = progress.nextOnApproveTitle {
                        return "Review the output above. Approve to continue to \(next), or leave a note to request changes."
                    }
                    return "Review the output above before continuing."
                }()
                Text(promptText)
                    .font(.system(size: 12.5))
                    .foregroundStyle(theme.swiftUIColor("text-2", fallback: p.secondaryText))

                if let failedCheck = progress.failedGateCheck {
                    Text("\(failedCheck.title) didn\u{2019}t pass, so this can\u{2019}t be approved. Request changes or reject it.")
                        .font(.system(size: 11.5))
                        .foregroundStyle(blockedFg)
                        .padding(.horizontal, 10)
                        .padding(.vertical, 7)
                        .frame(maxWidth: .infinity, alignment: .leading)
                        .background(blockedBg, in: RoundedRectangle(cornerRadius: 7))
                }

                // Feedback Input (when Request changes is configured)
                if canChanges {
                    TextField(
                        "Note for re-run (required when requesting changes)…",
                        text: $gateNote
                    )
                    .textFieldStyle(.plain)
                    .font(.system(size: 12))
                    .foregroundStyle(p.text)
                    .padding(.horizontal, 12)
                    .padding(.vertical, 10)
                    .background(panelBg, in: RoundedRectangle(cornerRadius: 8))
                    .overlay(RoundedRectangle(cornerRadius: 8).stroke(borderStrong, lineWidth: 1))
                }

                // Decision Action Row
                let approveBtn = Button {
                    Task { await decideGate(runId: run.id, nodeId: gate.id, decision: "approve") }
                } label: {
                    HStack(spacing: 5) {
                        Image(systemName: "checkmark")
                            .font(.system(size: 11, weight: .bold))
                        Text(isMutating ? "Working…" : approveLabel)
                            .font(.system(size: 12.5, weight: .bold))
                            .fixedSize(horizontal: true, vertical: false)
                    }
                    .foregroundStyle(approveFg)
                    .padding(.horizontal, 16)
                    .frame(height: 36)
                    .background(human, in: RoundedRectangle(cornerRadius: 8))
                }
                .buttonStyle(.plain)
                .opacity((isMutating || progress.failedGateCheck != nil) ? 0.5 : 1)
                .disabled(isMutating || progress.failedGateCheck != nil)

                let noteEmpty = gateNote.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
                let changesBtn = Button {
                    Task { await decideGate(runId: run.id, nodeId: gate.id, decision: "changes") }
                } label: {
                    HStack(spacing: 5) {
                        Image(systemName: "arrow.clockwise")
                            .font(.system(size: 11, weight: .semibold))
                        Text("Request changes")
                            .font(.system(size: 12.5, weight: .semibold))
                            .fixedSize(horizontal: true, vertical: false)
                    }
                    .foregroundStyle(p.text)
                    .padding(.horizontal, 14)
                    .frame(height: 36)
                    .background(p.surface, in: RoundedRectangle(cornerRadius: 8))
                    .overlay(RoundedRectangle(cornerRadius: 8).stroke(secondaryBorder, lineWidth: 1.2))
                }
                .buttonStyle(.plain)
                .opacity((isMutating || noteEmpty) ? 0.5 : 1)
                .disabled(isMutating || noteEmpty)

                let openRunBtn = Button {
                    context.navigate("/workflows/runs/\(run.id)")
                } label: {
                    Text("Open run ↗")
                        .font(.system(size: 12))
                        .foregroundStyle(theme.swiftUIColor("text-2", fallback: p.text))
                        .fixedSize(horizontal: true, vertical: false)
                        .padding(.horizontal, 12)
                        .frame(height: 36)
                        .background(secondaryBg, in: RoundedRectangle(cornerRadius: 8))
                        .overlay(RoundedRectangle(cornerRadius: 8).stroke(borderStrong, lineWidth: 1))
                }
                .buttonStyle(.plain)

                let rejectBtn = Button {
                    Task { await decideGate(runId: run.id, nodeId: gate.id, decision: "reject") }
                } label: {
                    Text("Reject & stop")
                        .font(.system(size: 12, weight: .semibold))
                        .foregroundStyle(blockedFg)
                        .fixedSize(horizontal: true, vertical: false)
                        .padding(.horizontal, 14)
                        .frame(height: 36)
                        .background(blockedBg, in: RoundedRectangle(cornerRadius: 8))
                        .overlay(RoundedRectangle(cornerRadius: 8).stroke(blocked.opacity(0.45), lineWidth: 1))
                }
                .buttonStyle(.plain)
                .disabled(isMutating)

                ViewThatFits(in: .horizontal) {
                    HStack(spacing: 10) {
                        approveBtn
                        if canChanges {
                            changesBtn
                            if let retryTitle = progress.retryTargetTitle {
                                Text("Re-runs from \(retryTitle)")
                                    .font(.system(size: 11))
                                    .foregroundStyle(p.tertiaryText)
                                    .fixedSize(horizontal: true, vertical: false)
                            }
                        }
                        Spacer(minLength: 8)
                        openRunBtn
                        rejectBtn
                    }
                    VStack(alignment: .leading, spacing: 8) {
                        HStack(spacing: 8) {
                            approveBtn
                            if canChanges { changesBtn }
                            Spacer(minLength: 4)
                            openRunBtn
                            rejectBtn
                        }
                        if canChanges, let retryTitle = progress.retryTargetTitle {
                            Text("Re-runs from \(retryTitle)")
                                .font(.system(size: 11))
                                .foregroundStyle(p.tertiaryText)
                        }
                    }
                }

                errorBanner
            }
            .padding(14)
        }
        .background(p.surface, in: RoundedRectangle(cornerRadius: 12))
        .clipShape(RoundedRectangle(cornerRadius: 12))
        .overlay(RoundedRectangle(cornerRadius: 12).stroke(human, lineWidth: 1.5))
    }

    // MARK: - 4. Settled Card (Done / Failed / Stopped)

    private func settledCard(run: API.WorkflowRun, name: String, progress: WorkflowRunProgress) -> some View {
        let p = theme.palette
        let sunken = theme.swiftUIColor("surface-sunken", fallback: p.surface)
        let accentSoft = theme.swiftUIColor("accent-soft", fallback: p.accent.opacity(0.16))
        let blockedBg = theme.swiftUIColor("pill-blocked-bg", fallback: Color.red.opacity(0.14))
        let blockedFg = theme.swiftUIColor("pill-blocked-fg", fallback: .red)
        let artifacts = WorkflowsLogic.runArtifacts(for: run)
        let libraryStatus = WorkflowsLogic.artifactLibraryStatus(run: run)

        return VStack(alignment: .leading, spacing: 12) {
            HStack(spacing: 8) {
                RoundedRectangle(cornerRadius: 5)
                    .fill(accentSoft)
                    .frame(width: 22, height: 22)
                    .overlay {
                        Image(systemName: "flowchart")
                            .font(.system(size: 11, weight: .semibold))
                            .foregroundStyle(p.accent)
                    }

                Text(name)
                    .font(.system(size: 13, weight: .semibold))
                    .foregroundStyle(p.text)
                    .lineLimit(1)

                if let elapsed = progress.elapsedSeconds {
                    Text("\(progress.completedCount)/\(progress.totalCount) steps · \(WorkflowsLogic.formatElapsed(elapsed))")
                        .font(.system(size: 11.5, design: .monospaced))
                        .foregroundStyle(p.tertiaryText)
                }

                Spacer(minLength: 8)

                WorkflowStatusPill(state: run.state)
            }

            if !progress.items.isEmpty {
                WorkflowHorizontalStepperView(items: progress.items)
            }

            if !run.error.isEmpty {
                Text(run.error)
                    .font(.system(size: 12))
                    .foregroundStyle(blockedFg)
                    .padding(10)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .background(blockedBg, in: RoundedRectangle(cornerRadius: 8))
            }

            if !artifacts.isEmpty {
                WorkflowArtifactPreviewCardView(
                    run: run,
                    images: artifacts,
                    headerTitle: "GENERATED ARTIFACTS",
                    nextActionCaption: libraryStatus.label,
                    primaryPreviewLabel: "Quick Look",
                    thumbnailSize: CGSize(width: 196, height: 136)
                )
            }

            HStack(spacing: 8) {
                Button("Open workflow run") {
                    context.navigate("/workflows/runs/\(run.id)")
                }
                .buttonStyle(.vesper())

                if run.state == .done && libraryStatus.tone == .done {
                    Button("View in Library") {
                        context.navigate("/library")
                    }
                    .buttonStyle(.vesper())
                }

                if let wfId = workflowIdForEdit {
                    Button("Edit workflow") {
                        context.navigate("/workflows/\(wfId)")
                    }
                    .buttonStyle(.vesper())
                }
            }

            errorBanner
        }
        .padding(14)
        .background(sunken, in: RoundedRectangle(cornerRadius: 10))
        .overlay(RoundedRectangle(cornerRadius: 10).stroke(p.border, lineWidth: 1))
    }

    @ViewBuilder
    private var errorBanner: some View {
        if let errorMessage {
            Text(errorMessage)
                .font(.system(size: theme.pointSize(.small)))
                .foregroundStyle(theme.swiftUIColor("pill-blocked-fg", fallback: .red))
        }
    }

    // MARK: - Mutations

    private func startWorkflow(card: ChatWorkflowRunCard) {
        guard !isStarting else { return }
        isStarting = true
        errorMessage = nil
        Task {
            do {
                let run = try await context.store.mutate(
                    API.startChatWorkflow(
                        id: chatId,
                        body: API.WorkflowRunStart(input: card.input, messageId: messageId, workflowId: card.workflowID)
                    ),
                    invalidating: QueryInvalidation(resources: ["chats", "workflows", "workflow-runs"])
                )
                context.showToast(ToastItemModel(id: "chat.workflow", title: "Started \(run.name)", tone: .success))
            } catch {
                errorMessage = (error as? APIError)?.userMessage ?? error.localizedDescription
            }
            isStarting = false
        }
    }

    private func decideGate(runId: String, nodeId: String, decision: String) async {
        guard !isMutating else { return }
        isMutating = true
        errorMessage = nil
        defer { isMutating = false }
        let trimmed = gateNote.trimmingCharacters(in: .whitespacesAndNewlines)
        do {
            _ = try await context.store.mutate(
                API.decideWorkflowGate(
                    id: runId,
                    body: API.WorkflowGateDecision(
                        decision: decision,
                        nodeId: nodeId,
                        note: trimmed.isEmpty ? nil : trimmed
                    )
                ),
                invalidating: QueryInvalidation(resources: ["chats", "workflows", "workflow-runs"])
            )
            gateNote = ""
            _ = await context.store.refetch(API.listChatWorkflowRuns(id: chatId))
            let toastTitle = switch decision {
            case "approve": "Approved workflow gate"
            case "changes": "Requested changes — re-running"
            default: "Rejected and stopped workflow"
            }
            context.showToast(ToastItemModel(id: "chat.workflow.gate.\(runId)", title: toastTitle, tone: .success))
        } catch {
            errorMessage = (error as? APIError)?.userMessage ?? error.localizedDescription
        }
    }

    private func stopRun(_ runId: String) async {
        guard !isMutating else { return }
        isMutating = true
        errorMessage = nil
        defer { isMutating = false }
        do {
            _ = try await context.store.mutate(
                API.stopWorkflowRun(id: runId),
                invalidating: QueryInvalidation(resources: ["chats", "workflows", "workflow-runs"])
            )
            _ = await context.store.refetch(API.listChatWorkflowRuns(id: chatId))
        } catch {
            errorMessage = (error as? APIError)?.userMessage ?? error.localizedDescription
        }
    }
}
