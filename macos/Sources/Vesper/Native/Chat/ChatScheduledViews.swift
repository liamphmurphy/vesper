import SwiftUI
import VesperCore

// MARK: - Header Schedule Pill & Popover

/// Interactive schedule capsule rendered beside the conversation title on a scheduled chat.
struct ChatScheduleHeaderPill: View {
    @Environment(\.vesperTheme) private var theme

    let summary: API.ChatScheduledTaskSummary
    let isRunning: Bool
    let isMutating: Bool
    let onToggleEnabled: @MainActor (Bool) -> Void
    let onRunNow: @MainActor () -> Void
    let onEditSchedule: @MainActor () -> Void
    let onOpenAllSchedules: @MainActor () -> Void

    @State private var showPopover = false

    private var pillLabel: String {
        let cadence = ScheduledLogic.compactCadence(summary)
        if !summary.enabled {
            return "Paused · \(cadence)"
        }
        if let next = ScheduledLogic.shortUntil(summary.nextRunAt) {
            return "\(cadence) · Next \(next)"
        }
        return cadence
    }

    var body: some View {
        let p = theme.palette
        let active = summary.enabled
        Button {
            showPopover.toggle()
        } label: {
            HStack(spacing: 5) {
                Image(systemName: active ? "clock" : "pause.circle")
                    .font(.system(size: 11, weight: .medium))
                    .foregroundStyle(active ? p.accent : p.secondaryText)
                Text(pillLabel)
                    .font(.system(size: theme.pointSize(.small), weight: .medium))
                    .foregroundStyle(active ? p.text : p.secondaryText)
                    .lineLimit(1)
                Image(systemName: "chevron.down")
                    .font(.system(size: 9, weight: .semibold))
                    .foregroundStyle(p.tertiaryText)
            }
            .padding(.horizontal, 10)
            .padding(.vertical, 4)
            .background(
                (active ? p.accent.opacity(theme.mode == .dark ? 0.15 : 0.11) : p.surface),
                in: Capsule()
            )
            .overlay(
                Capsule().stroke(
                    active ? p.accent.opacity(0.45) : p.border,
                    lineWidth: 1
                )
            )
            .contentShape(Capsule())
        }
        .buttonStyle(.plain)
        .help("View or adjust this chat’s schedule")
        .popover(isPresented: $showPopover, arrowEdge: .bottom) {
            VStack(alignment: .leading, spacing: 12) {
                HStack {
                    Label("Schedule", systemImage: "clock")
                        .font(.system(size: theme.pointSize(.body), weight: .semibold))
                        .foregroundStyle(p.text)
                    Spacer()
                    Toggle(
                        summary.enabled ? "Active" : "Paused",
                        isOn: Binding(
                            get: { summary.enabled },
                            set: { next in onToggleEnabled(next) }
                        )
                    )
                    .toggleStyle(.switch)
                    .controlSize(.small)
                    .disabled(isMutating)
                }

                Divider()

                VStack(alignment: .leading, spacing: 6) {
                    factRow("Cadence", ScheduledLogic.compactCadence(summary))
                    factRow("Time zone", summary.timezone)
                    if let next = summary.nextRunAt, let parsed = APIDate.parse(next) {
                        factRow("Next run", parsed.formatted(date: .abbreviated, time: .shortened))
                    } else if !summary.enabled {
                        factRow("Next run", "Paused")
                    }
                    factRow("Context", summary.freshContextPerRun ? "Fresh session each run" : "Continuous context")
                }

                Divider()

                HStack(spacing: 8) {
                    Button {
                        showPopover = false
                        onRunNow()
                    } label: {
                        Label(isRunning ? "Running…" : "Run now", systemImage: "play.fill")
                            .frame(maxWidth: .infinity)
                    }
                    .buttonStyle(.vesper(.primary))
                    .disabled(isRunning || isMutating)

                    Button("Edit schedule…") {
                        showPopover = false
                        onEditSchedule()
                    }
                    .buttonStyle(.vesper())
                }

                Button {
                    showPopover = false
                    onOpenAllSchedules()
                } label: {
                    HStack {
                        Text("All Schedules")
                        Spacer()
                        Image(systemName: "arrow.up.right")
                            .font(.caption2)
                    }
                    .font(.system(size: theme.pointSize(.small)))
                    .foregroundStyle(p.secondaryText)
                }
                .buttonStyle(.plain)
            }
            .padding(14)
            .frame(width: 280)
        }
    }

    private func factRow(_ label: String, _ value: String) -> some View {
        let p = theme.palette
        return HStack(spacing: 8) {
            Text(label)
                .font(.system(size: theme.pointSize(.small)))
                .foregroundStyle(p.secondaryText)
            Spacer(minLength: 8)
            Text(value)
                .font(.system(size: theme.pointSize(.small), weight: .medium))
                .foregroundStyle(p.text)
                .lineLimit(1)
        }
    }
}

/// Clickable Space chip shown beside the Schedule Pill in `ChatScreen.headerBar`.
struct ChatSpaceHeaderChip: View {
    @Environment(\.vesperTheme) private var theme

    let space: API.ChatSpaceRef
    let onOpen: @MainActor () -> Void

    var body: some View {
        let p = theme.palette
        let dotColor = Color(cssHex: SpacesLogic.colorHex(for: space.color)) ?? p.accent
        Button(action: onOpen) {
            HStack(spacing: 5) {
                Circle()
                    .fill(dotColor)
                    .frame(width: 7, height: 7)
                Text(space.name)
                    .font(.system(size: theme.pointSize(.small), weight: .medium))
                    .foregroundStyle(p.text)
                    .lineLimit(1)
            }
            .padding(.horizontal, 9)
            .padding(.vertical, 4)
            .background(p.surface, in: Capsule())
            .overlay(Capsule().stroke(p.border, lineWidth: 1))
            .contentShape(Capsule())
        }
        .buttonStyle(.plain)
        .help("Open \(space.name) Space")
    }
}

/// Compact context-mode badge in the scheduled chat header ("Fresh / run" vs "Shared ctx").
struct ChatFreshContextHeaderBadge: View {
    @Environment(\.vesperTheme) private var theme

    let freshPerRun: Bool

    var body: some View {
        let doneColor = Tone.done.color
        let p = theme.palette
        Text(freshPerRun ? "Fresh / run" : "Shared ctx")
            .font(.system(size: theme.pointSize(.micro), weight: .medium))
            .foregroundStyle(freshPerRun ? doneColor : p.secondaryText)
            .padding(.horizontal, 8)
            .padding(.vertical, 3.5)
            .background(
                (freshPerRun ? doneColor.opacity(0.12) : p.surface),
                in: Capsule()
            )
            .overlay(
                Capsule().stroke(
                    freshPerRun ? doneColor.opacity(0.35) : p.border,
                    lineWidth: 1
                )
            )
            .help(
                freshPerRun
                    ? "Each scheduled firing starts a fresh harness context window while preserving this transcript."
                    : "Scheduled firings continue the same context window across runs."
            )
    }
}

/// One-click "Run now" trigger button in the scheduled chat header.
struct ChatRunNowHeaderButton: View {
    @Environment(\.vesperTheme) private var theme

    let isRunning: Bool
    let disabled: Bool
    let onRunNow: @MainActor () -> Void

    var body: some View {
        let p = theme.palette
        Button(action: onRunNow) {
            HStack(spacing: 5) {
                if isRunning {
                    ProgressView()
                        .controlSize(.mini)
                } else {
                    Image(systemName: "play.fill")
                        .font(.system(size: 9, weight: .semibold))
                        .foregroundStyle(p.accent)
                }
                Text(isRunning ? "Running" : "Run now")
                    .font(.system(size: theme.pointSize(.small), weight: .medium))
                    .foregroundStyle(p.text)
                    .lineLimit(1)
            }
            .padding(.horizontal, 9)
            .padding(.vertical, 4)
            .background(p.surface, in: Capsule())
            .overlay(Capsule().stroke(p.border, lineWidth: 1))
            .contentShape(Capsule())
        }
        .buttonStyle(.plain)
        .disabled(isRunning || disabled)
        .opacity(isRunning || disabled ? 0.65 : 1)
        .help("Trigger this scheduled task right now")
    }
}

// MARK: - Briefing-Style Run Divider in Transcript

/// Slim horizontal Run Divider replacing raw cron prompt bubbles in a scheduled chat transcript.
struct ChatScheduledRunDividerView: View {
    @Environment(\.vesperTheme) private var theme

    let run: API.ChatMessageScheduledRun
    let cleanPrompt: String
    let isLatestFreshBoundary: Bool
    let onEditSchedulePrompt: (@MainActor () -> Void)?

    @State private var showPrompt = false

    private var dotColor: Color {
        switch run.state {
        case .failed: return Tone.danger.color
        case .waiting: return Tone.human.color
        case .running: return Tone.done.color
        default:
            return isLatestFreshBoundary ? theme.palette.accent : Tone.done.color
        }
    }

    var body: some View {
        let p = theme.palette
        let accentLine = isLatestFreshBoundary ? p.accent.opacity(0.45) : p.border
        let summary = ScheduledLogic.runDividerSummary(run)

        VStack(alignment: .leading, spacing: 8) {
            HStack(spacing: 10) {
                Rectangle()
                    .fill(accentLine)
                    .frame(height: 1)

                HStack(spacing: 7) {
                    Circle()
                        .fill(dotColor)
                        .frame(width: 7, height: 7)
                    Text(summary)
                        .font(.system(size: theme.pointSize(.micro), weight: isLatestFreshBoundary ? .medium : .regular))
                        .foregroundStyle(isLatestFreshBoundary ? p.text : p.secondaryText)
                        .lineLimit(1)

                    if !cleanPrompt.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
                        Rectangle()
                            .fill(p.border)
                            .frame(width: 1, height: 12)
                        Button {
                            withAnimation(.easeInOut(duration: 0.16)) {
                                showPrompt.toggle()
                            }
                        } label: {
                            HStack(spacing: 3) {
                                Text("Prompt")
                                Image(systemName: showPrompt ? "chevron.down" : "chevron.right")
                                    .font(.system(size: 8.5, weight: .semibold))
                            }
                            .font(.system(size: theme.pointSize(.micro), weight: .medium))
                            .foregroundStyle(p.accent)
                            .contentShape(Rectangle())
                        }
                        .buttonStyle(.plain)
                        .help(showPrompt ? "Hide scheduled prompt" : "Show scheduled prompt")
                    }
                }
                .padding(.horizontal, 11)
                .padding(.vertical, 5)
                .background(
                    isLatestFreshBoundary
                        ? theme.swiftUIColor("surface-raised", fallback: p.surface)
                        : p.surface,
                    in: Capsule()
                )
                .overlay(
                    Capsule().stroke(
                        run.state == .failed
                            ? Tone.danger.color.opacity(0.45)
                            : (isLatestFreshBoundary ? p.accent.opacity(0.5) : p.border),
                        lineWidth: 1
                    )
                )

                Rectangle()
                    .fill(accentLine)
                    .frame(height: 1)

                if isLatestFreshBoundary && run.state == .done {
                    Text("NEW")
                        .font(.system(size: 9.5, weight: .bold))
                        .foregroundStyle(Tone.human.color)
                        .padding(.horizontal, 7)
                        .padding(.vertical, 3)
                        .background(Tone.human.color.opacity(0.18), in: Capsule())
                }
            }
            .padding(.vertical, 4)

            if showPrompt {
                VStack(alignment: .leading, spacing: 8) {
                    HStack {
                        Text("Scheduled prompt")
                            .font(.system(size: theme.pointSize(.micro), weight: .semibold))
                            .foregroundStyle(p.secondaryText)
                        Spacer()
                        if let onEditSchedulePrompt {
                            Button("Edit schedule prompt") {
                                onEditSchedulePrompt()
                            }
                            .buttonStyle(.plain)
                            .font(.system(size: theme.pointSize(.micro), weight: .medium))
                            .foregroundStyle(p.accent)
                        }
                    }
                    Text(cleanPrompt)
                        .font(.system(size: theme.pointSize(.small)))
                        .foregroundStyle(p.text)
                        .textSelection(.enabled)
                        .fixedSize(horizontal: false, vertical: true)
                }
                .padding(12)
                .frame(maxWidth: .infinity, alignment: .leading)
                .background(p.surface, in: RoundedRectangle(cornerRadius: 10))
                .overlay(RoundedRectangle(cornerRadius: 10).stroke(p.border, lineWidth: 1))
                .transition(.opacity.combined(with: .move(edge: .top)))
            }

            if run.state == .failed, let err = run.error?.trimmingCharacters(in: .whitespacesAndNewlines), !err.isEmpty {
                HStack(alignment: .top, spacing: 8) {
                    Image(systemName: "exclamationmark.triangle.fill")
                        .foregroundStyle(Tone.danger.color)
                        .font(.system(size: 12))
                        .padding(.top, 1)
                    VStack(alignment: .leading, spacing: 2) {
                        Text("Scheduled run failed")
                            .font(.system(size: theme.pointSize(.small), weight: .semibold))
                            .foregroundStyle(Tone.danger.color)
                        Text(err)
                            .font(.system(size: theme.pointSize(.small)))
                            .foregroundStyle(p.text)
                            .textSelection(.enabled)
                    }
                    Spacer(minLength: 0)
                }
                .padding(10)
                .background(Tone.danger.color.opacity(0.10), in: RoundedRectangle(cornerRadius: 9))
                .overlay(RoundedRectangle(cornerRadius: 9).stroke(Tone.danger.color.opacity(0.35), lineWidth: 1))
            }
        }
    }
}
