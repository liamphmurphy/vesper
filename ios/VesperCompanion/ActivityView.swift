import SwiftUI
import VesperCore

enum ActivityRoute: Hashable {
    case run(String)
}

/// Mission Control on the phone: what's running now (agent runs, chat turns, workflows and
/// scheduled jobs) with the stop controls the API allows, plus each harness's plan usage.
struct ActivityView: View {
    let connection: CompanionConnectionManager

    @State private var runs: [API.Run] = []
    @State private var chats: [API.ChatSession] = []
    @State private var workflows: [API.WorkflowRun] = []
    @State private var scheduledTasks: [API.ScheduledTask] = []
    @State private var harnesses: [API.HarnessActivity] = []
    @State private var loading = false
    @State private var loadedOnce = false
    @State private var errorMessage: String?
    @State private var busy: Set<String> = []
    @State private var refreshTick = 0
    @State private var path = NavigationPath()
    @State private var cancelTarget: API.Run?

    private static let runsReq = API.listRuns(state: .live)
    private static let chatsReq = API.listChats(archived: false)
    private static let workflowsReq = API.listWorkflowRuns()
    private static let scheduledReq = API.listScheduledTasks()
    private static let dockReq = API.getPersonaDock()

    var body: some View {
        NavigationStack(path: $path) {
            List {
                if let errorMessage {
                    Text(errorMessage)
                        .font(.callout)
                        .foregroundStyle(.red)
                }
                let liveRuns = CompanionActivityLogic.liveRuns(runs)
                let runningChats = CompanionActivityLogic.runningChats(chats)
                let activeWorkflows = CompanionActivityLogic.activeWorkflows(workflows)
                let runningJobs = CompanionActivityLogic.runningScheduled(scheduledTasks)
                let upcoming = CompanionActivityLogic.upcomingScheduled(scheduledTasks)
                let nothingRunning = liveRuns.isEmpty && runningChats.isEmpty && activeWorkflows.isEmpty && runningJobs.isEmpty

                if nothingRunning && (loadedOnce || !loading) {
                    ContentUnavailableView(
                        "Nothing Running",
                        systemImage: "moon.zzz",
                        description: Text("Active runs, chat replies, workflows and scheduled jobs show up here while they work.")
                    )
                }
                if !liveRuns.isEmpty {
                    Section("Active Runs (\(liveRuns.count))") {
                        ForEach(liveRuns, id: \.id) { run in
                            NavigationLink(value: ActivityRoute.run(run.id)) {
                                ActivityRunRow(run: run)
                            }
                            .swipeActions(edge: .trailing) {
                                ForEach(CompanionActivityLogic.controls(for: run), id: \.rawValue) { action in
                                    Button(CompanionActivityLogic.controlLabel(action), role: action == .cancel ? .destructive : nil) {
                                        if action == .cancel {
                                            cancelTarget = run
                                        } else {
                                            Task { await control(run, action) }
                                        }
                                    }
                                    .tint(action == .cancel ? .red : .orange)
                                }
                            }
                        }
                    }
                }
                if !runningChats.isEmpty {
                    Section("Chats Replying (\(runningChats.count))") {
                        ForEach(runningChats, id: \.id) { chat in
                            Button {
                                AppRouter.shared.openChat(id: chat.id, title: chat.title.isEmpty ? "Chat" : chat.title)
                            } label: {
                                ActivityChatRow(chat: chat, busy: busy.contains(chat.id))
                            }
                            .buttonStyle(.plain)
                            .swipeActions(edge: .trailing) {
                                Button("Stop", role: .destructive) { Task { await stopChat(chat) } }
                            }
                        }
                    }
                }
                if !activeWorkflows.isEmpty {
                    Section("Workflows (\(activeWorkflows.count))") {
                        ForEach(activeWorkflows, id: \.id) { run in
                            ActivityWorkflowRow(run: run, busy: busy.contains(run.id)) {
                                Task { await stopWorkflow(run) }
                            }
                        }
                    }
                }
                if !runningJobs.isEmpty || !upcoming.isEmpty {
                    Section("Scheduled") {
                        ForEach(runningJobs) { job in
                            ActivityScheduledRow(
                                name: job.task.name,
                                detail: job.run.state == .waiting ? "Waiting" : "Running · \(APIDate.duration(since: job.run.startedAt))",
                                symbol: "clock.badge.checkmark",
                                tint: .green
                            )
                        }
                        ForEach(upcoming, id: \.id) { task in
                            ActivityScheduledRow(
                                name: task.name,
                                detail: nextRunLabel(task.nextRunAt),
                                symbol: "clock",
                                tint: .secondary
                            )
                        }
                    }
                }
                let connected = harnesses.filter(\.connected)
                if !connected.isEmpty {
                    Section("Usage") {
                        ForEach(connected, id: \.harness) { activity in
                            HarnessUsageRow(activity: activity)
                        }
                    }
                }
            }
            .navigationTitle("Activity")
            .navigationDestination(for: ActivityRoute.self) { route in
                switch route {
                case .run(let id):
                    ActivityRunDetailView(connection: connection, runId: id)
                }
            }
            .refreshable { await load() }
            .task(id: "\(connection.state)|\(refreshTick)") {
                // Server events come in bursts while agents work; reload once things settle.
                if refreshTick > 0 { try? await Task.sleep(for: .seconds(1)) }
                guard !Task.isCancelled else { return }
                await load(silent: refreshTick > 0)
            }
            .onChange(of: connection.eventVersion) { _, _ in refreshTick += 1 }
            .onChange(of: AppRouter.shared.pendingRunId, initial: true) { _, runId in
                guard let runId else { return }
                path = NavigationPath([ActivityRoute.run(runId)])
                AppRouter.shared.pendingRunId = nil
            }
            .confirmationDialog(
                "Cancel this run?",
                isPresented: Binding(get: { cancelTarget != nil }, set: { if !$0 { cancelTarget = nil } }),
                titleVisibility: .visible,
                presenting: cancelTarget
            ) { run in
                Button("Cancel Run", role: .destructive) { Task { await control(run, .cancel) } }
            } message: { run in
                Text("\(CompanionActivityLogic.title(of: run)) stops now. Work it hasn't committed may be lost.")
            }
        }
    }

    private func nextRunLabel(_ iso: String?) -> String {
        guard let date = APIDate.parse(iso) else { return "Not scheduled" }
        return "Next \(date.formatted(.relative(presentation: .named)))"
    }

    private func load(silent: Bool = false) async {
        let store = connection.queryStore
        if !loadedOnce {
            runs = store.entry(Self.runsReq).data?.runs ?? runs
            chats = store.entry(Self.chatsReq).data?.chats ?? chats
            workflows = store.entry(Self.workflowsReq).data?.runs ?? workflows
            scheduledTasks = store.entry(Self.scheduledReq).data?.tasks ?? scheduledTasks
            harnesses = store.entry(Self.dockReq).data?.harnesses ?? harnesses
        }
        guard connection.apiClient != nil else { return }
        if !silent { loading = true }
        defer { loading = false }

        async let runsEntry = store.refetch(Self.runsReq)
        async let chatsEntry = store.refetch(Self.chatsReq)
        async let workflowsEntry = store.refetch(Self.workflowsReq)
        async let scheduledEntry = store.refetch(Self.scheduledReq)
        async let dockEntry = store.refetch(Self.dockReq)
        let (r, c, w, s, d) = await (runsEntry, chatsEntry, workflowsEntry, scheduledEntry, dockEntry)

        if let data = r.data { runs = data.runs }
        if let data = c.data { chats = data.chats }
        if let data = w.data { workflows = data.runs }
        if let data = s.data { scheduledTasks = data.tasks }
        if let data = d.data { harnesses = data.harnesses }
        loadedOnce = true

        // Runs are the heart of this screen; the other lists only add to it.
        if let error = r.error, r.data == nil {
            if !silent { errorMessage = error.userMessage }
        } else {
            errorMessage = nil
        }
    }

    private func act(_ id: String, _ work: (APIClient) async throws -> Void) async {
        guard let client = connection.apiClient, !busy.contains(id) else { return }
        busy.insert(id)
        defer { busy.remove(id) }
        do {
            try await work(client)
            errorMessage = nil
            await load(silent: true)
        } catch {
            errorMessage = (error as? APIError)?.userMessage ?? error.localizedDescription
        }
    }

    private func control(_ run: API.Run, _ action: API.ControlRunAction) async {
        await act(run.id) { _ = try await $0.send(API.controlRun(id: run.id, action: action)) }
    }

    private func stopChat(_ chat: API.ChatSession) async {
        await act(chat.id) { _ = try await $0.send(API.cancelChatTurn(id: chat.id)) }
    }

    private func stopWorkflow(_ run: API.WorkflowRun) async {
        await act(run.id) { _ = try await $0.send(API.stopWorkflowRun(id: run.id)) }
    }
}

// MARK: - Rows

/// A harness's symbol in a tinted circle. Animated characters replace this later.
struct HarnessBadge: View {
    let harness: String
    var tint: Color = .accentColor

    var body: some View {
        Image(systemName: CompanionActivityLogic.harnessSymbol(harness))
            .font(.footnote.weight(.semibold))
            .foregroundStyle(tint)
            .frame(width: 30, height: 30)
            .background(tint.opacity(0.14), in: Circle())
            .accessibilityLabel(CompanionActivityLogic.harnessLabel(harness))
    }
}

private struct ActivityRunRow: View {
    let run: API.Run

    var body: some View {
        let attention = CompanionActivityLogic.needsAttention(run)
        HStack(spacing: 12) {
            HarnessBadge(harness: run.harness, tint: attention ? .orange : .accentColor)
            VStack(alignment: .leading, spacing: 3) {
                Text(CompanionActivityLogic.title(of: run))
                    .font(.body.weight(.medium))
                    .lineLimit(2)
                Text([run.agent.name, run.ticketKey.isEmpty ? nil : run.ticketKey].compactMap { $0 }.joined(separator: " · "))
                    .font(.caption)
                    .foregroundStyle(.secondary)
                    .lineLimit(1)
                HStack(spacing: 6) {
                    Text(CompanionActivityLogic.stateLabel(run))
                        .foregroundStyle(attention ? .orange : .secondary)
                    Text("· \(APIDate.duration(since: run.startedAt))")
                        .foregroundStyle(.secondary)
                }
                .font(.caption2.weight(.medium))
            }
        }
        .padding(.vertical, 2)
    }
}

private struct ActivityChatRow: View {
    let chat: API.ChatSession
    let busy: Bool

    var body: some View {
        HStack(spacing: 12) {
            HarnessBadge(harness: chat.harness.rawValue)
            VStack(alignment: .leading, spacing: 3) {
                Text(chat.title.isEmpty ? "Untitled chat" : chat.title)
                    .font(.body.weight(.medium))
                    .lineLimit(2)
                let who = chat.speaker?.name ?? chat.persona?.name ?? chat.agent.name
                Text([who, chat.space?.name].compactMap { $0 }.filter { !$0.isEmpty }.joined(separator: " · "))
                    .font(.caption)
                    .foregroundStyle(.secondary)
                    .lineLimit(1)
            }
            Spacer()
            if busy {
                ProgressView().controlSize(.small)
            } else {
                Image(systemName: "chevron.right")
                    .font(.caption.weight(.semibold))
                    .foregroundStyle(.tertiary)
            }
        }
        .contentShape(Rectangle())
        .padding(.vertical, 2)
    }
}

private struct ActivityWorkflowRow: View {
    let run: API.WorkflowRun
    let busy: Bool
    let onStop: () -> Void

    var body: some View {
        let waiting = run.state == .waiting
        HStack(spacing: 12) {
            Image(systemName: "point.3.connected.trianglepath.dotted")
                .font(.footnote.weight(.semibold))
                .foregroundStyle(waiting ? .orange : .accentColor)
                .frame(width: 30, height: 30)
                .background((waiting ? Color.orange : Color.accentColor).opacity(0.14), in: Circle())
            VStack(alignment: .leading, spacing: 3) {
                Text(run.name.isEmpty ? "Workflow run" : run.name)
                    .font(.body.weight(.medium))
                    .lineLimit(2)
                Text(waiting ? "Waiting at a gate for your approval" : stepSummary)
                    .font(.caption)
                    .foregroundStyle(waiting ? .orange : .secondary)
                    .lineLimit(1)
            }
            Spacer()
            Button("Stop", role: .destructive, action: onStop)
                .buttonStyle(.bordered)
                .controlSize(.small)
                .disabled(busy)
        }
        .padding(.vertical, 2)
    }

    private var stepSummary: String {
        guard let step = run.steps.last else { return "Running · \(APIDate.duration(since: run.createdAt))" }
        return "Step \(step.nodeId) · \(APIDate.duration(since: run.createdAt))"
    }
}

private struct ActivityScheduledRow: View {
    let name: String
    let detail: String
    let symbol: String
    let tint: Color

    var body: some View {
        HStack(spacing: 12) {
            Image(systemName: symbol)
                .foregroundStyle(tint)
                .frame(width: 30)
            VStack(alignment: .leading, spacing: 2) {
                Text(name).font(.body.weight(.medium)).lineLimit(1)
                Text(detail).font(.caption).foregroundStyle(.secondary)
            }
        }
    }
}

/// One harness: how many runs it has going and each plan allowance window, as the desktop
/// rail's usage popover shows them.
private struct HarnessUsageRow: View {
    let activity: API.HarnessActivity

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            HStack(spacing: 10) {
                HarnessBadge(harness: activity.harness, tint: activity.limitedUntil != nil ? .red : .accentColor)
                VStack(alignment: .leading, spacing: 1) {
                    Text(activity.label).font(.body.weight(.medium))
                    if activity.running > 0 {
                        Text("\(activity.running) working now")
                            .font(.caption)
                            .foregroundStyle(.secondary)
                    }
                }
                Spacer()
                Text(ChatHarnessUsageLogic.compactBadge(for: activity))
                    .font(.caption.weight(.semibold).monospacedDigit())
                    .foregroundStyle(.secondary)
            }
            ForEach(ChatHarnessUsageLogic.railUsageRows(for: activity)) { usage in
                if usage.unavailable == true {
                    if let sub = usage.sub {
                        Text(sub).font(.caption).foregroundStyle(.secondary)
                    }
                } else {
                    VStack(alignment: .leading, spacing: 3) {
                        HStack {
                            Text(usage.title).font(.caption.weight(.medium))
                            Spacer()
                            Text(usage.value ?? "").font(.caption.monospacedDigit())
                        }
                        ProgressView(value: usage.fraction ?? 0)
                            .tint(color(usage.tone))
                        if let meta = usage.meta, !meta.isEmpty {
                            Text(meta.joined(separator: " · "))
                                .font(.caption2)
                                .foregroundStyle(.secondary)
                        }
                    }
                }
            }
        }
        .padding(.vertical, 4)
    }

    private func color(_ tone: UsageTone?) -> Color {
        switch tone {
        case .limited: .red
        case .warn: .orange
        default: .accentColor
        }
    }
}
