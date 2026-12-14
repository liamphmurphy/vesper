import SwiftUI
import VesperCore

/// Native right-rail `Runs` inspector tab for scheduled chats:
/// shows the live schedule summary & controls card, filterable run history cards
/// that jump straight to each run's divider in the transcript, and 30-day stats.
struct ChatRunsInspectorView: View {
    @Environment(NativeScreenContext.self) private var context
    @Environment(\.vesperTheme) private var theme

    let chatId: String
    let isMutating: Bool
    let onJumpToMessage: @MainActor (String) -> Void
    let onRunNow: @MainActor (String, String) -> Void
    let onToggleEnabled: @MainActor (String, Bool) -> Void
    let onEditSchedule: @MainActor (String) -> Void

    private enum RunFilter: String, CaseIterable {
        case all = "All"
        case failed = "Failed"
    }

    @State private var filter: RunFilter = .all

    private static let tasksRequest = API.listScheduledTasks()
    private static let spacesRequest = API.listChatSpaces()

    private var sessionRequest: APIRequest<API.ChatSession> {
        API.getChat(id: chatId)
    }

    private var messagesRequest: APIRequest<API.ListChatMessagesResponse> {
        API.listChatMessages(id: chatId, limit: 200)
    }

    var body: some View {
        let p = theme.palette
        let store = context.store
        let session = store.entry(sessionRequest).data
        let messages = store.entry(messagesRequest).data?.messages ?? []
        let tasks = store.entry(Self.tasksRequest).data?.tasks ?? []
        let spaces = store.entry(Self.spacesRequest).data?.spaces ?? []

        let summary = session?.scheduledTask
        let fullTask = tasks.first(where: { $0.id == summary?.id || $0.chatId == chatId })
        let taskId = fullTask?.id ?? summary?.id
        let taskName = fullTask?.name ?? summary?.name ?? session?.title ?? "Scheduled task"
        let isEnabled = fullTask?.enabled ?? summary?.enabled ?? true
        let freshContextPerRun = fullTask?.freshContextPerRun ?? summary?.freshContextPerRun ?? true
        let isRunning = session?.state == .running
            || summary?.lastRunState == .running
            || fullTask?.runs.first?.state == .running

        let runs = fullTask?.runs ?? []
        let failedCount = runs.filter { $0.state == .failed }.count
        let visibleRuns: [API.ScheduledRun] = filter == .failed
            ? runs.filter { $0.state == .failed }
            : runs
        let followUpsByMessage = ScheduledLogic.followUpCountsByRunMessageId(messages: messages)
        let stats = ScheduledLogic.recentRunStats(runs)

        let resolvedSpace: (id: String, name: String, color: API.ChatSpaceColor)? = {
            if let s = session?.space {
                return (s.id, s.name, s.color)
            }
            if let spId = fullTask?.spaceId, let matched = spaces.first(where: { $0.id == spId }) {
                return (matched.id, matched.name, matched.color)
            }
            return nil
        }()

        let cadenceText: String = {
            if let fullTask { return ScheduledLogic.compactCadence(fullTask) }
            if let summary { return ScheduledLogic.compactCadence(summary) }
            return "Scheduled"
        }()

        let nextRunText: String = {
            if !isEnabled { return "Paused" }
            let iso = fullTask?.nextRunAt ?? summary?.nextRunAt
            if let iso, let parsed = APIDate.parse(iso) {
                return parsed.formatted(date: .abbreviated, time: .shortened)
            }
            return "—"
        }()

        ScrollView {
            VStack(alignment: .leading, spacing: 14) {
                // Schedule Summary & Controls Card
                VStack(alignment: .leading, spacing: 10) {
                    HStack(spacing: 8) {
                        Text("SCHEDULE")
                            .font(.system(size: theme.pointSize(.micro), weight: .semibold))
                            .tracking(0.6)
                            .foregroundStyle(p.tertiaryText)
                        Spacer()
                        if let taskId {
                            HStack(spacing: 6) {
                                Text(isEnabled ? "Active" : "Paused")
                                    .font(.system(size: theme.pointSize(.micro), weight: .medium))
                                    .foregroundStyle(isEnabled ? Tone.done.color : p.secondaryText)
                                Toggle("", isOn: Binding(
                                    get: { isEnabled },
                                    set: { next in onToggleEnabled(taskId, next) }
                                ))
                                .labelsHidden()
                                .toggleStyle(.switch)
                                .controlSize(.small)
                                .disabled(isMutating)
                            }
                        }
                    }

                    VStack(alignment: .leading, spacing: 6) {
                        factRow("Cadence", cadenceText)
                        factRow("Next run", nextRunText)
                        factRow("Context", freshContextPerRun ? "Fresh session each run" : "Continuous context")
                        if let sp = resolvedSpace {
                            HStack(spacing: 8) {
                                Text("Space")
                                    .font(.system(size: theme.pointSize(.small)))
                                    .foregroundStyle(p.secondaryText)
                                Spacer(minLength: 8)
                                Button {
                                    context.navigate("/spaces/\(sp.id)")
                                } label: {
                                    HStack(spacing: 5) {
                                        Circle()
                                            .fill(Color(cssHex: SpacesLogic.colorHex(for: sp.color)) ?? p.accent)
                                            .frame(width: 7, height: 7)
                                        Text(sp.name)
                                            .font(.system(size: theme.pointSize(.small), weight: .medium))
                                            .foregroundStyle(p.text)
                                            .lineLimit(1)
                                    }
                                }
                                .buttonStyle(.plain)
                            }
                        }
                        factRow("Alerts", "Desktop + Updates · Fails → Needs you")
                    }

                    if let taskId {
                        HStack(spacing: 8) {
                            Button {
                                onRunNow(taskId, taskName)
                            } label: {
                                Label(isRunning ? "Running…" : "Run now", systemImage: "play.fill")
                                    .frame(maxWidth: .infinity)
                            }
                            .buttonStyle(.vesper(.primary))
                            .controlSize(.small)
                            .disabled(isRunning || isMutating)

                            Button("Edit schedule…") {
                                onEditSchedule(taskId)
                            }
                            .buttonStyle(.vesper())
                            .controlSize(.small)
                        }
                        .padding(.top, 2)
                    }
                }
                .padding(12)
                .background(p.surface, in: RoundedRectangle(cornerRadius: 10))
                .overlay(RoundedRectangle(cornerRadius: 10).stroke(p.border, lineWidth: 1))

                // Recent Runs Header + Filter
                HStack(spacing: 6) {
                    Text("RECENT RUNS")
                        .font(.system(size: theme.pointSize(.micro), weight: .semibold))
                        .tracking(0.6)
                        .foregroundStyle(p.tertiaryText)
                    Spacer()
                    ForEach(RunFilter.allCases, id: \.self) { item in
                        let active = filter == item
                        Button {
                            filter = item
                        } label: {
                            HStack(spacing: 4) {
                                Text(item.rawValue)
                                if item == .failed && failedCount > 0 {
                                    Text("\(failedCount)")
                                        .font(.system(size: theme.pointSize(.micro), weight: .semibold, design: .monospaced))
                                }
                            }
                            .font(.system(size: theme.pointSize(.micro), weight: active ? .semibold : .medium))
                            .foregroundStyle(
                                active
                                    ? (item == .failed ? Tone.danger.color : p.accent)
                                    : p.secondaryText
                            )
                            .padding(.horizontal, 8)
                            .padding(.vertical, 3)
                            .background(
                                active
                                    ? (item == .failed ? Tone.danger.color.opacity(0.14) : p.selected)
                                    : p.surface,
                                in: Capsule()
                            )
                            .overlay(
                                Capsule().stroke(
                                    active
                                        ? (item == .failed ? Tone.danger.color.opacity(0.45) : p.accent.opacity(0.6))
                                        : p.border,
                                    lineWidth: 1
                                )
                            )
                        }
                        .buttonStyle(.plain)
                    }
                }

                // Run History Cards
                if visibleRuns.isEmpty {
                    VStack(spacing: 6) {
                        Image(systemName: filter == .failed ? "checkmark.circle" : "clock")
                            .font(.system(size: 18))
                            .foregroundStyle(p.tertiaryText)
                        Text(filter == .failed ? "No failed runs." : "No runs recorded yet.")
                            .font(.system(size: theme.pointSize(.small)))
                            .foregroundStyle(p.tertiaryText)
                    }
                    .frame(maxWidth: .infinity)
                    .padding(.vertical, 24)
                } else {
                    VStack(spacing: 8) {
                        ForEach(visibleRuns, id: \.id) { run in
                            let followUps = run.triggerMessageId.flatMap { followUpsByMessage[$0] } ?? 0
                            runCard(run: run, followUps: followUps)
                        }
                    }
                }

                // 30d Stats Footer
                Divider()
                HStack(spacing: 8) {
                    Text(stats.footerLabel)
                        .font(.system(size: theme.pointSize(.micro)))
                        .foregroundStyle(p.tertiaryText)
                        .lineLimit(1)
                    Spacer(minLength: 4)
                    Button {
                        context.navigate("/scheduled")
                    } label: {
                        HStack(spacing: 3) {
                            Text("All Schedules")
                            Image(systemName: "arrow.up.right")
                                .font(.system(size: 9))
                        }
                        .font(.system(size: theme.pointSize(.micro), weight: .medium))
                        .foregroundStyle(p.accent)
                    }
                    .buttonStyle(.plain)
                }
            }
            .padding(12)
        }
        .onAppear {
            context.store.load(Self.tasksRequest)
            context.store.load(Self.spacesRequest)
        }
    }

    private func factRow(_ label: String, _ value: String) -> some View {
        let p = theme.palette
        return HStack(alignment: .firstTextBaseline, spacing: 8) {
            Text(label)
                .font(.system(size: theme.pointSize(.small)))
                .foregroundStyle(p.secondaryText)
            Spacer(minLength: 8)
            Text(value)
                .font(.system(size: theme.pointSize(.small), weight: .medium))
                .foregroundStyle(p.text)
                .multilineTextAlignment(.trailing)
                .lineLimit(2)
        }
    }

    private func runCard(run: API.ScheduledRun, followUps: Int) -> some View {
        let p = theme.palette
        let dotColor: Color = {
            switch run.state {
            case .failed: return Tone.danger.color
            case .waiting: return Tone.human.color
            case .running: return p.accent
            default: return Tone.done.color
            }
        }()

        let duration = ScheduledLogic.runDurationLabel(startedAt: run.startedAt, finishedAt: run.finishedAt)
        var metaParts: [String] = []
        if let duration { metaParts.append(run.state == .running ? "Running \(duration)" : duration) }
        if run.costMicros > 0 { metaParts.append(ScheduledLogic.moneyLabel(micros: run.costMicros)) }
        if run.freshContext == true { metaParts.append("Fresh ctx") }
        if followUps > 0 {
            metaParts.append("+\(followUps) follow-up\(followUps == 1 ? "" : "s")")
        }
        let metaText = metaParts.joined(separator: " · ")

        let previewText: String? = {
            let err = run.error.trimmingCharacters(in: .whitespacesAndNewlines)
            if run.state == .failed && !err.isEmpty { return err }
            let sum = run.summary.trimmingCharacters(in: .whitespacesAndNewlines)
            return sum.isEmpty ? nil : sum
        }()

        let canJump = (run.triggerMessageId?.isEmpty == false) || (run.href?.isEmpty == false)

        return Button {
            if let msgId = run.triggerMessageId, !msgId.isEmpty {
                onJumpToMessage(msgId)
            } else if let href = run.href, !href.isEmpty {
                context.navigate(href)
            }
        } label: {
            VStack(alignment: .leading, spacing: 5) {
                HStack(spacing: 6) {
                    Circle()
                        .fill(dotColor)
                        .frame(width: 7, height: 7)
                    Text(ScheduledLogic.runTimestampLabel(run.startedAt, separator: " · "))
                        .font(.system(size: theme.pointSize(.small), weight: .semibold))
                        .foregroundStyle(p.text)
                        .lineLimit(1)
                    Spacer(minLength: 4)
                    Text(shWsScheduledTriggerLabel(rawTrigger: run.trigger.rawValue))
                        .font(.system(size: theme.pointSize(.micro), weight: .medium))
                        .foregroundStyle(p.secondaryText)
                        .padding(.horizontal, 6)
                        .padding(.vertical, 2)
                        .background(p.background, in: Capsule())
                        .overlay(Capsule().stroke(p.border, lineWidth: 1))
                }

                if !metaText.isEmpty {
                    Text(metaText)
                        .font(.system(size: theme.pointSize(.micro), design: .monospaced))
                        .foregroundStyle(p.tertiaryText)
                        .lineLimit(1)
                }

                if let previewText {
                    Text(previewText)
                        .font(.system(size: theme.pointSize(.small)))
                        .foregroundStyle(run.state == .failed ? Tone.danger.color : p.secondaryText)
                        .lineLimit(2)
                        .multilineTextAlignment(.leading)
                }
            }
            .padding(10)
            .frame(maxWidth: .infinity, alignment: .leading)
            .background(p.surface, in: RoundedRectangle(cornerRadius: 9))
            .overlay(
                RoundedRectangle(cornerRadius: 9).stroke(
                    run.state == .failed ? Tone.danger.color.opacity(0.4) : p.border,
                    lineWidth: 1
                )
            )
            .contentShape(RoundedRectangle(cornerRadius: 9))
        }
        .buttonStyle(.plain)
        .disabled(!canJump)
        .help(canJump ? "Jump to this run in the conversation" : "")
    }
}
