import SwiftUI
import VesperCore

/// One run: its status and cost, the controls it allows, its approvals, plan and steps as they
/// happen, the files it touched, and its delegated runs. Reached from Activity and from
/// `vesper://runs/<id>` links.
struct ActivityRunDetailView: View {
    let connection: CompanionConnectionManager

    @State private var runId: String
    @State private var detail: API.RunDetail?
    @State private var loading = false
    @State private var errorMessage: String?
    @State private var busy = false
    @State private var refreshTick = 0
    @State private var confirmCancel = false
    @State private var showReadFiles = false
    @Environment(\.openURL) private var openURL

    init(connection: CompanionConnectionManager, runId: String) {
        self.connection = connection
        self._runId = State(initialValue: runId)
    }

    var body: some View {
        List {
            if let errorMessage {
                Text(errorMessage)
                    .font(.callout)
                    .foregroundStyle(.red)
            }
            if let detail {
                content(detail)
            } else if loading {
                ProgressView().frame(maxWidth: .infinity)
            }
        }
        .navigationTitle(detail.map { CompanionActivityLogic.title(of: $0.run) } ?? "Run")
        .navigationBarTitleDisplayMode(.inline)
        .refreshable { await load() }
        .task(id: "\(runId)|\(connection.state)|\(refreshTick)") {
            if refreshTick > 0 { try? await Task.sleep(for: .seconds(1)) }
            guard !Task.isCancelled else { return }
            await load(silent: refreshTick > 0)
        }
        .onChange(of: connection.eventVersion) { _, _ in
            // A finished run doesn't change any more; only follow live ones.
            guard let state = detail?.run.state.rawValue, RunLogic.liveStates.contains(state) else { return }
            refreshTick += 1
        }
        .confirmationDialog("Cancel this run?", isPresented: $confirmCancel, titleVisibility: .visible) {
            Button("Cancel Run", role: .destructive) { Task { await control(.cancel) } }
        } message: {
            Text("It stops now. Work it hasn't committed may be lost.")
        }
    }

    @ViewBuilder
    private func content(_ detail: API.RunDetail) -> some View {
        let run = detail.run
        Section {
            header(run)
            if let outcome = run.outcome?.trimmingCharacters(in: .whitespacesAndNewlines), !outcome.isEmpty {
                Text(outcome)
                    .font(.callout)
                    .textSelection(.enabled)
            }
            stats(run)
        }

        let controls = CompanionActivityLogic.controls(for: run)
        if !controls.isEmpty || run.chatId != nil || run.prUrl != nil {
            Section {
                ForEach(controls, id: \.rawValue) { action in
                    Button(role: action == .cancel ? .destructive : nil) {
                        if action == .cancel {
                            confirmCancel = true
                        } else {
                            Task { await control(action) }
                        }
                    } label: {
                        Label(CompanionActivityLogic.controlLabel(action), systemImage: controlSymbol(action))
                    }
                    .disabled(busy)
                }
                if let chatId = run.chatId {
                    Button {
                        AppRouter.shared.openChat(id: chatId, title: CompanionActivityLogic.title(of: run))
                    } label: {
                        Label("Open Chat", systemImage: "bubble.left.and.bubble.right")
                    }
                }
                if let prUrl = run.prUrl, let url = URL(string: prUrl) {
                    Button {
                        openURL(url)
                    } label: {
                        Label(run.prNumber.map { "Pull Request #\($0)" } ?? "Pull Request", systemImage: "arrow.triangle.pull")
                    }
                }
            }
        }

        let pending = detail.approvals.filter { $0.state == .pending }
        if !pending.isEmpty {
            Section("Waiting for Approval") {
                ForEach(pending, id: \.id) { approval in
                    approvalRow(approval)
                }
            }
        }

        if !run.plan.isEmpty {
            Section("Plan") {
                ForEach(run.plan.sorted { $0.position < $1.position }, id: \.position) { step in
                    Label {
                        Text(step.text).font(.subheadline)
                    } icon: {
                        planIcon(step.state)
                    }
                }
            }
        }

        let activity = ChatTurnActivity.fold(events: detail.events.map(ChatRunEvent.init))
        if !activity.steps.isEmpty {
            Section("Steps (\(activity.steps.count))") {
                ForEach(activity.steps, id: \.key) { step in
                    Label {
                        VStack(alignment: .leading, spacing: 2) {
                            Text(step.title).font(.subheadline)
                            if let detail = step.detail, !detail.isEmpty {
                                Text(detail)
                                    .font(.caption.monospaced())
                                    .foregroundStyle(.secondary)
                                    .lineLimit(2)
                            }
                        }
                    } icon: {
                        stepIcon(step.state)
                    }
                }
            }
        }

        let files = CompanionActivityLogic.files(events: detail.events, workspacePath: run.workspacePath)
        let changed = files.filter(\.isChanged)
        let read = files.filter { !$0.isChanged }
        if !files.isEmpty {
            Section {
                ForEach(changed) { file in
                    FileChangeRow(path: file.path, additions: file.additions, deletions: file.deletions)
                }
                if !read.isEmpty {
                    DisclosureGroup("Read \(read.count) file\(read.count == 1 ? "" : "s")", isExpanded: $showReadFiles) {
                        ForEach(read) { file in
                            Text(file.path)
                                .font(.caption.monospaced())
                                .foregroundStyle(.secondary)
                        }
                    }
                }
            } header: {
                Text(changed.isEmpty ? "Files" : "Files Changed (\(changed.count))")
            } footer: {
                if !changed.isEmpty {
                    let added = changed.reduce(0) { $0 + $1.additions }
                    let removed = changed.reduce(0) { $0 + $1.deletions }
                    Text("+\(added) −\(removed) lines across \(changed.count) file\(changed.count == 1 ? "" : "s")")
                }
            }
        }

        if !detail.childRuns.isEmpty {
            Section("Delegated Runs (\(detail.childRuns.count))") {
                ForEach(detail.childRuns, id: \.id) { child in
                    NavigationLink(value: ActivityRoute.run(child.id)) {
                        VStack(alignment: .leading, spacing: 2) {
                            Text(CompanionActivityLogic.title(of: child)).font(.subheadline)
                            Text("\(child.agent.name) · \(CompanionActivityLogic.stateLabel(child))")
                                .font(.caption)
                                .foregroundStyle(.secondary)
                        }
                    }
                }
            }
        }
    }

    private func header(_ run: API.Run) -> some View {
        HStack(alignment: .top, spacing: 12) {
            HarnessBadge(harness: run.harness, tint: tint(run))
            VStack(alignment: .leading, spacing: 4) {
                Text(CompanionActivityLogic.title(of: run))
                    .font(.headline)
                Text([run.agent.name, run.ticketKey.isEmpty ? nil : run.ticketKey, run.projectKey]
                    .compactMap { $0 }.filter { !$0.isEmpty }.joined(separator: " · "))
                    .font(.caption)
                    .foregroundStyle(.secondary)
                NeedsYouPill(text: CompanionActivityLogic.stateLabel(run), tint: tint(run))
            }
        }
        .padding(.vertical, 2)
    }

    @ViewBuilder
    private func stats(_ run: API.Run) -> some View {
        LabeledContent("Harness", value: [CompanionActivityLogic.harnessLabel(run.harness), run.model]
            .filter { !$0.isEmpty }.joined(separator: " · "))
        LabeledContent(run.endedAt == nil ? "Running for" : "Took", value: APIDate.duration(since: run.startedAt, until: run.endedAt))
        LabeledContent("Tool calls", value: "\(run.toolCalls)")
        LabeledContent("Tokens", value: "\(formatCount(run.inputTokens)) in · \(formatCount(run.outputTokens)) out")
        if run.costUsd > 0 {
            LabeledContent("Cost", value: run.costUsd.formatted(.currency(code: "USD")))
        }
        if let branch = run.branch, !branch.isEmpty {
            LabeledContent("Branch") {
                Text(branch).font(.caption.monospaced())
            }
        }
    }

    private func approvalRow(_ approval: API.Approval) -> some View {
        VStack(alignment: .leading, spacing: 6) {
            Text(approval.actionSummary).font(.subheadline.weight(.medium))
            if !approval.riskSummary.isEmpty {
                Text(approval.riskSummary).font(.caption).foregroundStyle(.secondary)
            }
            if let preview = approval.actionPreview, !preview.isEmpty {
                Text(preview)
                    .font(.caption.monospaced())
                    .lineLimit(6)
                    .textSelection(.enabled)
            }
            HStack {
                Button("Approve") { Task { await decide(approval, .approve) } }
                    .buttonStyle(.borderedProminent)
                Button("Deny", role: .destructive) { Task { await decide(approval, .deny) } }
                    .buttonStyle(.bordered)
            }
            .controlSize(.small)
            .disabled(busy)
        }
        .padding(.vertical, 2)
    }

    private func tint(_ run: API.Run) -> Color {
        if CompanionActivityLogic.needsAttention(run) { return .orange }
        switch run.state {
        case .failed, .blocked: return .red
        case .completed: return .green
        case .cancelled: return .secondary
        default: return .accentColor
        }
    }

    private func controlSymbol(_ action: API.ControlRunAction) -> String {
        switch action {
        case .pause: "pause.circle"
        case .resume: "play.circle"
        case .cancel: "stop.circle"
        case .retry: "arrow.clockwise.circle"
        default: "circle"
        }
    }

    @ViewBuilder
    private func planIcon(_ state: API.PlanStep.State) -> some View {
        switch state {
        case .done: Image(systemName: "checkmark.circle.fill").foregroundStyle(.green)
        case .current: Image(systemName: "circle.dotted.circle").foregroundStyle(.tint)
        case .needsHuman: Image(systemName: "person.crop.circle.badge.exclamationmark").foregroundStyle(.orange)
        case .failed: Image(systemName: "xmark.circle.fill").foregroundStyle(.red)
        default: Image(systemName: "circle").foregroundStyle(.secondary)
        }
    }

    @ViewBuilder
    private func stepIcon(_ state: ChatStepState) -> some View {
        switch state {
        case .done: Image(systemName: "checkmark.circle.fill").foregroundStyle(.green)
        case .active: Image(systemName: "circle.dotted.circle").foregroundStyle(.tint)
        case .failed: Image(systemName: "xmark.circle.fill").foregroundStyle(.red)
        case .planned: Image(systemName: "circle").foregroundStyle(.secondary)
        }
    }

    private func formatCount(_ n: Int) -> String {
        n.formatted(.number.notation(.compactName))
    }

    // MARK: - Loading and actions

    private func load(silent: Bool = false) async {
        let req = API.getRun(id: runId)
        if detail == nil, let cached = connection.queryStore.entry(req).data {
            detail = cached
        }
        guard connection.apiClient != nil else { return }
        if !silent { loading = true }
        defer { loading = false }
        let entry = await connection.queryStore.refetch(req)
        if let data = entry.data {
            detail = data
            errorMessage = nil
        } else if !silent, let error = entry.error {
            errorMessage = error.userMessage
        }
    }

    private func act(_ work: (APIClient) async throws -> Void) async {
        guard let client = connection.apiClient, !busy else { return }
        busy = true
        defer { busy = false }
        do {
            try await work(client)
            errorMessage = nil
            await load(silent: true)
        } catch {
            errorMessage = (error as? APIError)?.userMessage ?? error.localizedDescription
        }
    }

    private func control(_ action: API.ControlRunAction) async {
        guard let client = connection.apiClient, !busy else { return }
        busy = true
        defer { busy = false }
        do {
            let updated = try await client.send(API.controlRun(id: runId, action: action))
            errorMessage = nil
            // Retry starts a new run; follow it rather than staying on the failed one.
            if updated.id != runId {
                detail = nil
                runId = updated.id
            } else {
                await load(silent: true)
            }
        } catch {
            errorMessage = (error as? APIError)?.userMessage ?? error.localizedDescription
        }
    }

    private func decide(_ approval: API.Approval, _ decision: API.DecideApprovalDecision) async {
        await act { _ = try await $0.send(API.decideApproval(id: approval.id, decision: decision)) }
    }
}
