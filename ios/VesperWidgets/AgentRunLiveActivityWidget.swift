import ActivityKit
import SwiftUI
import VesperCore
import WidgetKit

/// Renders active Vesper agent runs on the Lock Screen, StandBy, and Dynamic Island.
struct AgentRunLiveActivityWidget: Widget {
    var body: some WidgetConfiguration {
        ActivityConfiguration(for: AgentRunActivityAttributes.self) { context in
            LockScreenLiveActivityView(
                attributes: context.attributes,
                state: context.state
            )
            .widgetURL(context.attributes.deepLinkURL)
            .activityBackgroundTint(Color(.secondarySystemBackground).opacity(0.92))
            .activitySystemActionForegroundColor(.primary)
        } dynamicIsland: { context in
            let tint = statusTint(for: context.state)
            let symbol = CompanionLiveActivityLogic.statusSymbol(
                for: context.state,
                harness: context.attributes.harness
            )

            return DynamicIsland {
                DynamicIslandExpandedRegion(.leading) {
                    HStack(spacing: 8) {
                        StatusSymbolBadge(symbol: symbol, tint: tint, size: 28)
                        VStack(alignment: .leading, spacing: 1) {
                            Text(displayAgentName(context.attributes))
                                .font(.caption.weight(.semibold))
                                .lineLimit(1)
                            if !context.attributes.ticketKey.isEmpty {
                                Text(context.attributes.ticketKey)
                                    .font(.caption2.monospaced())
                                    .foregroundStyle(.secondary)
                                    .lineLimit(1)
                            } else {
                                Text(CompanionActivityLogic.harnessLabel(context.attributes.harness))
                                    .font(.caption2)
                                    .foregroundStyle(.secondary)
                                    .lineLimit(1)
                            }
                        }
                    }
                }

                DynamicIslandExpandedRegion(.trailing) {
                    VStack(alignment: .trailing, spacing: 2) {
                        ElapsedOrTerminalLabel(
                            startedAt: context.attributes.startedAt,
                            state: context.state,
                            tint: tint
                        )
                        if context.state.toolCalls > 0 {
                            Text("\(context.state.toolCalls) \(context.state.toolCalls == 1 ? "tool" : "tools")")
                                .font(.caption2.monospacedDigit())
                                .foregroundStyle(.secondary)
                        }
                    }
                }

                DynamicIslandExpandedRegion(.bottom) {
                    VStack(alignment: .leading, spacing: 6) {
                        Text(context.attributes.title)
                            .font(.subheadline.weight(.semibold))
                            .lineLimit(1)

                        HStack(spacing: 6) {
                            if context.state.needsAttention {
                                Text("Needs You")
                                    .font(.caption2.weight(.semibold))
                                    .padding(.horizontal, 6)
                                    .padding(.vertical, 2)
                                    .background(Color.orange.opacity(0.22), in: Capsule())
                                    .foregroundStyle(.orange)
                            }
                            Text(subtitleText(for: context.state))
                                .font(.caption)
                                .foregroundStyle(.secondary)
                                .lineLimit(1)
                            Spacer(minLength: 0)
                            if context.state.stepsTotal > 0 {
                                Text("\(context.state.stepsDone)/\(context.state.stepsTotal)")
                                    .font(.caption2.monospacedDigit().weight(.medium))
                                    .foregroundStyle(.secondary)
                            }
                        }

                        if let fraction = context.state.progressFraction {
                            ProgressView(value: fraction)
                                .tint(tint)
                        }
                    }
                    .padding(.top, 2)
                }
            } compactLeading: {
                Image(systemName: symbol)
                    .font(.caption.weight(.semibold))
                    .foregroundStyle(tint)
            } compactTrailing: {
                if let badge = CompanionLiveActivityLogic.compactTrailingBadge(for: context.state) {
                    Text(badge)
                        .font(.caption2.monospacedDigit().weight(.semibold))
                        .foregroundStyle(tint)
                        .lineLimit(1)
                } else {
                    Text(timerInterval: context.attributes.startedAt...Date.distantFuture, countsDown: false)
                        .font(.caption2.monospacedDigit().weight(.medium))
                        .foregroundStyle(.secondary)
                        .multilineTextAlignment(.trailing)
                        .frame(maxWidth: 46)
                }
            } minimal: {
                Image(systemName: symbol)
                    .font(.caption2.weight(.semibold))
                    .foregroundStyle(tint)
            }
            .widgetURL(context.attributes.deepLinkURL)
            .keylineTint(tint)
        }
    }
}

private struct LockScreenLiveActivityView: View {
    let attributes: AgentRunActivityAttributes
    let state: AgentRunLiveActivityState

    var body: some View {
        let tint = statusTint(for: state)
        let symbol = CompanionLiveActivityLogic.statusSymbol(for: state, harness: attributes.harness)

        VStack(alignment: .leading, spacing: 10) {
            HStack(spacing: 10) {
                StatusSymbolBadge(symbol: symbol, tint: tint, size: 32)

                VStack(alignment: .leading, spacing: 2) {
                    HStack(spacing: 6) {
                        Text(displayAgentName(attributes))
                            .font(.caption.weight(.semibold))
                            .foregroundStyle(.secondary)
                        if !attributes.ticketKey.isEmpty {
                            Text(attributes.ticketKey)
                                .font(.caption2.monospaced().weight(.medium))
                                .padding(.horizontal, 5)
                                .padding(.vertical, 1)
                                .background(tint.opacity(0.14), in: Capsule())
                                .foregroundStyle(tint)
                        }
                    }
                    Text(attributes.title)
                        .font(.headline)
                        .lineLimit(1)
                }

                Spacer(minLength: 8)

                ElapsedOrTerminalLabel(
                    startedAt: attributes.startedAt,
                    state: state,
                    tint: tint
                )
            }

            HStack(spacing: 8) {
                if state.needsAttention {
                    Label("Needs You", systemImage: "hand.raised.fill")
                        .font(.caption2.weight(.semibold))
                        .padding(.horizontal, 7)
                        .padding(.vertical, 3)
                        .background(Color.orange.opacity(0.18), in: Capsule())
                        .foregroundStyle(.orange)
                }

                Text(subtitleText(for: state))
                    .font(.subheadline)
                    .foregroundStyle(state.needsAttention ? .primary : .secondary)
                    .lineLimit(1)

                Spacer(minLength: 4)

                if state.stepsTotal > 0 {
                    Text("\(state.stepsDone)/\(state.stepsTotal) steps")
                        .font(.caption.monospacedDigit())
                        .foregroundStyle(.secondary)
                } else if state.toolCalls > 0 {
                    Text("\(state.toolCalls) \(state.toolCalls == 1 ? "tool" : "tools")")
                        .font(.caption.monospacedDigit())
                        .foregroundStyle(.secondary)
                }
            }

            if let fraction = state.progressFraction {
                ProgressView(value: fraction)
                    .tint(tint)
            }
        }
        .padding(.horizontal, 16)
        .padding(.vertical, 14)
    }
}

private struct StatusSymbolBadge: View {
    let symbol: String
    let tint: Color
    let size: CGFloat

    var body: some View {
        Image(systemName: symbol)
            .font(.system(size: size * 0.45, weight: .semibold))
            .foregroundStyle(tint)
            .frame(width: size, height: size)
            .background(tint.opacity(0.16), in: Circle())
    }
}

private struct ElapsedOrTerminalLabel: View {
    let startedAt: Date
    let state: AgentRunLiveActivityState
    let tint: Color

    var body: some View {
        if state.isTerminal {
            Text(state.statusLabel)
                .font(.caption.weight(.semibold))
                .padding(.horizontal, 8)
                .padding(.vertical, 3)
                .background(tint.opacity(0.16), in: Capsule())
                .foregroundStyle(tint)
        } else {
            Text(timerInterval: startedAt...Date.distantFuture, countsDown: false)
                .font(.caption.monospacedDigit().weight(.semibold))
                .foregroundStyle(.secondary)
                .multilineTextAlignment(.trailing)
        }
    }
}

private func displayAgentName(_ attributes: AgentRunActivityAttributes) -> String {
    let name = attributes.agentName.trimmingCharacters(in: .whitespacesAndNewlines)
    return name.isEmpty ? "Vesper" : name
}

private func subtitleText(for state: AgentRunLiveActivityState) -> String {
    let step = state.currentStep.trimmingCharacters(in: .whitespacesAndNewlines)
    if state.needsAttention {
        return step.isEmpty ? state.statusLabel : "\(state.statusLabel) · \(step)"
    }
    if !step.isEmpty && !state.isTerminal {
        return step
    }
    return state.statusLabel
}

private func statusTint(for state: AgentRunLiveActivityState) -> Color {
    if state.needsAttention {
        return .orange
    }
    switch state.state {
    case "completed": return .green
    case "failed": return .red
    case "cancelled": return .secondary
    case "waiting_for_quota", "paused": return .orange
    default: return .indigo
    }
}
