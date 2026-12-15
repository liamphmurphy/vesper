import SwiftUI
import VesperCore

/// The transcript owns the event subscription and timer. Publish only the small
/// presentation snapshot to the dock so clock ticks never invalidate message rows.
@MainActor
@Observable
final class ChatDockFeed {
    struct Turn: Equatable {
        let chatId: String
        let runId: String?
        let since: String?

        var morphID: String? { since.map { "turn-card-\($0)" } }
    }

    struct Snapshot: Equatable {
        let turn: Turn
        var scene: ActivitySceneKind = .thinking
        var tint: Color = .accentColor
        var title = "Working…"
        var target: String?
        var duration: String?
        var plan: ChatPlanProgress?
        var diff = ChatLiveDiffSummary()
    }

    var latest: Snapshot?

    func snapshot(for turn: Turn) -> Snapshot {
        guard let latest, latest.turn == turn else { return Snapshot(turn: turn) }
        return latest
    }
}

struct ChatActivityDock: View {
    @Environment(\.vesperTheme) private var theme
    let feed: ChatDockFeed
    let turn: ChatDockFeed.Turn
    let stopping: Bool
    let settling: Bool
    let onStop: @MainActor () async -> Void
    let onChanges: @MainActor (String) -> Void
    let onInspect: @MainActor () -> Void
    @State private var showPlan = false

    var body: some View {
        let item = feed.snapshot(for: turn)
        let p = theme.palette
        GeometryReader { proxy in
            let compact = proxy.size.width < 540
            HStack(spacing: compact ? 9 : 22) {
                ActivitySceneView(
                    kind: item.scene, stopping: stopping || settling,
                    width: compact ? 64 : 133, height: compact ? 46 : 79,
                    stageStyle: .diorama(tint: item.tint, ambientPulse: !stopping && !settling, fillWidth: true)
                )
                .frame(width: compact ? 64 : 133, height: compact ? 46 : 79)
                .clipShape(RoundedRectangle(cornerRadius: 10))
                .accessibilityHidden(true)

                VStack(alignment: .leading, spacing: 10) {
                    Button(action: onInspect) {
                        HStack(spacing: 8) {
                            ChatPulsingStatusDot(color: item.tint, size: 7, active: !stopping && !settling)
                            Text(stopping ? "Stopping…" : settling ? "Finishing…" : item.title)
                                .font(.system(size: theme.pointSize(.chat), weight: .semibold))
                                .foregroundStyle(p.text)
                                .lineLimit(1)
                            if let duration = item.duration {
                                Text(duration)
                                    .font(.system(size: theme.pointSize(.small)))
                                    .monospacedDigit()
                                    .fixedSize()
                                    .foregroundStyle(p.secondaryText)
                            }
                        }
                    }
                    .buttonStyle(.plain)
                    .help("Inspect this turn")
                    HStack(spacing: compact ? 6 : 14) {
                        if let plan = item.plan {
                            Button { showPlan.toggle() } label: {
                                HStack(spacing: 5) {
                                    Text(Self.planLabel(plan, compact: compact))
                                    Image(systemName: "chevron.right").imageScale(.small)
                                }
                            }
                            .buttonStyle(.plain)
                            .foregroundStyle(plan.failed > 0 ? theme.swiftUIColor("state-blocked", fallback: .red) : p.accent)
                            .popover(isPresented: $showPlan, arrowEdge: .top) {
                                ChatPinnedPlanChecklistBar(progress: plan, turnKey: turn.since ?? "", isExpanded: true)
                                    .frame(width: 370)
                                    .padding(8)
                            }
                        }
                        if !item.diff.isEmpty, let runId = turn.runId {
                            Button { onChanges(runId) } label: {
                                HStack(spacing: 7) {
                                    Image(systemName: "chevron.left.forwardslash.chevron.right")
                                    Text(compact ? "\(item.diff.files.count)" : "\(item.diff.files.count) \(item.diff.files.count == 1 ? "file" : "files")")
                                    if !compact {
                                        ChatLiveDiffCounts(additions: item.diff.additions, deletions: item.diff.deletions)
                                        Image(systemName: "chevron.right").imageScale(.small)
                                    }
                                }
                            }
                            .buttonStyle(.plain)
                            .help("Show changed files")
                        } else if let target = item.target, !target.isEmpty {
                            Text(target).truncationMode(.middle)
                        } else if item.plan == nil {
                            Button("View activity", action: onInspect).buttonStyle(.plain)
                        }
                    }
                    .lineLimit(1)
                    .font(.system(size: theme.pointSize(.small), weight: .medium))
                    .foregroundStyle(p.secondaryText)
                }
                .frame(maxWidth: .infinity, alignment: .leading)

                if !settling {
                    Button { Task { await onStop() } } label: {
                        HStack(spacing: 7) {
                            Image(systemName: "stop.fill").imageScale(.small)
                            if !compact { Text("Stop") }
                        }
                        .frame(minWidth: compact ? 34 : 84, minHeight: 34)
                        .contentShape(Rectangle())
                    }
                    .buttonStyle(.plain)
                    .foregroundStyle(theme.swiftUIColor("pill-blocked-fg", fallback: .red))
                    .background(Color.red.opacity(0.10), in: RoundedRectangle(cornerRadius: 10))
                    .overlay(RoundedRectangle(cornerRadius: 10).stroke(Color.red.opacity(0.24)))
                    .accessibilityLabel("Stop turn")
                    .disabled(stopping)
                    .padding(.trailing, compact ? 0 : 8)
                }
            }
            .padding(.horizontal, 10)
            .frame(width: proxy.size.width, height: proxy.size.height)
        }
        .frame(height: 97)
        .background(theme.swiftUIColor("surface-raised", fallback: p.surface), in: RoundedRectangle(cornerRadius: 15))
        .overlay(RoundedRectangle(cornerRadius: 15).stroke(p.accent.opacity(0.22)))
        .onChange(of: turn) { showPlan = false }
    }

    static func planLabel(_ plan: ChatPlanProgress, compact: Bool) -> String {
        let position = plan.activeStep.flatMap { active in plan.steps.firstIndex { $0.key == active.key } }
        if let position, !compact { return "Step \(position + 1) of \(plan.total)" }
        return "\(plan.completed)/\(plan.total)\(compact ? "" : " done")"
    }
}

struct ChatDockActions {
    let stop: @MainActor () async -> Void
    let model: ChatScreenModel
    let inspect: @MainActor () -> Void
}
