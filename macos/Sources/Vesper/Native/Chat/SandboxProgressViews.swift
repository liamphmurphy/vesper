import SwiftUI
import VesperCore

private struct SandboxProgressTrack: View {
    @Environment(\.vesperTheme) private var theme
    let fraction: Double?
    var height: CGFloat = 7

    var body: some View {
        let p = theme.palette
        GeometryReader { geo in
            ZStack(alignment: .leading) {
                Capsule().fill(theme.swiftUIColor("track", fallback: p.border))
                if let fraction {
                    Capsule().fill(p.accent).frame(width: max(height, geo.size.width * min(1, max(0, fraction))))
                } else {
                    Capsule().fill(p.accent.opacity(0.45)).frame(width: geo.size.width * 0.35)
                }
            }
        }
        .frame(height: height)
    }
}

/// Option 2: In-chat sandbox handoff card shown inside `ChatLiveActivityCardView`
/// when a first-run chat turn queues while `agent-base.erofs` downloads or verifies.
struct ChatSandboxHandoffCardView: View {
    @Environment(\.vesperTheme) private var theme
    let prep: SandboxPrepState
    let onShowLogs: () -> Void
    let onRestartStack: () -> Void

    var body: some View {
        let p = theme.palette
        let failed = prep.stage == .failed
        let doneColor = theme.swiftUIColor("state-done", fallback: .green)
        let blockedColor = theme.swiftUIColor("state-blocked", fallback: .red)
        let metrics = [prep.bytesSummary, prep.rateText].compactMap { $0 }.joined(separator: " · ")

        VStack(alignment: .leading, spacing: 10) {
            HStack(alignment: .firstTextBaseline, spacing: 8) {
                VStack(alignment: .leading, spacing: 3) {
                    Text(prep.cardHeadline).font(.system(size: theme.pointSize(.body), weight: .semibold)).foregroundStyle(p.text)
                    Text(subtitle).font(.system(size: theme.pointSize(.small)))
                        .foregroundStyle(failed ? blockedColor : p.secondaryText).fixedSize(horizontal: false, vertical: true)
                }
                Spacer(minLength: 8)
                if let badge = prep.stage == .verifying ? "100%" : (prep.stage == .downloading ? prep.percentInt.map { "\($0)%" } : nil) {
                    Text(badge).font(.system(size: theme.pointSize(.title), weight: .bold, design: .monospaced))
                        .monospacedDigit().foregroundStyle(p.accent)
                }
            }

            if !failed {
                SandboxProgressTrack(fraction: prep.fraction, height: 8)
                if !metrics.isEmpty || prep.etaText != nil {
                    HStack(spacing: 8) {
                        if !metrics.isEmpty {
                            Text(metrics).font(.system(size: theme.pointSize(.micro), design: .monospaced))
                                .monospacedDigit().foregroundStyle(p.secondaryText)
                        }
                        Spacer(minLength: 8)
                        if let eta = prep.etaText {
                            Text("\(eta) remaining").font(.system(size: theme.pointSize(.micro), design: .monospaced))
                                .monospacedDigit().foregroundStyle(p.tertiaryText)
                        }
                    }
                }
                HStack(spacing: 6) {
                    stagePill("Server", done: true, active: false, doneColor: doneColor, p: p)
                    arrow(p)
                    stagePill(prep.stage == .downloading ? (prep.percentInt.map { "Download \($0)%" } ?? "Download") : "Download",
                              done: prep.stage != .downloading, active: prep.stage == .downloading, doneColor: doneColor, p: p)
                    arrow(p)
                    stagePill("Verify SHA-256", done: prep.stage == .warming, active: prep.stage == .verifying, doneColor: doneColor, p: p)
                    arrow(p)
                    stagePill("Start reply", done: false, active: prep.stage == .warming, doneColor: doneColor, p: p)
                }
            }

            Divider()

            HStack(spacing: 8) {
                Text(failed ? "Check your network or disk space, then restart the stack."
                            : "One-time setup — explore Knowledge or Settings while this finishes.")
                    .font(.system(size: theme.pointSize(.micro))).foregroundStyle(p.tertiaryText).lineLimit(2)
                Spacer(minLength: 8)
                if failed { Button("Restart Stack", action: onRestartStack).buttonStyle(.vesper(.primary)) }
                Button("Logs", action: onShowLogs).buttonStyle(.vesper())
            }
        }
        .padding(14)
        .background(theme.swiftUIColor("surface-sunken", fallback: p.surface), in: RoundedRectangle(cornerRadius: 12, style: .continuous))
        .overlay(RoundedRectangle(cornerRadius: 12, style: .continuous).stroke(failed ? blockedColor.opacity(0.45) : p.border))
    }

    private var subtitle: String {
        switch prep.stage {
        case .downloading: "Your message is queued and will start automatically once verification finishes."
        case .verifying: "Checking SHA-256 integrity of agent-base.erofs — almost ready to start."
        case .warming: "Booting the local microVM runner for your queued turn…"
        case .failed: prep.errorDetail ?? "The sandbox image couldn't be prepared."
        }
    }

    private func arrow(_ p: NativePalette) -> some View {
        Image(systemName: "arrow.right").font(.system(size: 9, weight: .semibold)).foregroundStyle(p.tertiaryText.opacity(0.7))
    }

    private func stagePill(_ title: String, done: Bool, active: Bool, doneColor: Color, p: NativePalette) -> some View {
        HStack(spacing: 4) {
            Image(systemName: done ? "checkmark.circle.fill" : (active ? "circle.inset.filled" : "circle"))
                .font(.system(size: 10, weight: .semibold))
                .foregroundStyle(done ? doneColor : (active ? p.accent : p.tertiaryText))
            Text(title).font(.system(size: theme.pointSize(.micro), weight: active || done ? .semibold : .regular))
                .foregroundStyle(done ? doneColor : (active ? p.text : p.secondaryText)).lineLimit(1)
        }
        .padding(.horizontal, 8).padding(.vertical, 4)
        .background(done ? doneColor.opacity(0.14) : (active ? p.accent.opacity(0.16) : p.surface), in: Capsule())
        .overlay(Capsule().stroke(active ? p.accent.opacity(0.55) : p.border, lineWidth: 0.75))
    }
}

/// Option 3: Inline sandbox readiness strip inside `WelcomeFirstPersonaStep`.
struct WizardSandboxReadinessStrip: View {
    @Environment(\.vesperTheme) private var theme
    let prep: SandboxPrepState
    let armed: Bool
    let onDisarm: () -> Void
    let onShowLogs: () -> Void
    let onRestartStack: () -> Void

    var body: some View {
        let p = theme.palette
        let failed = prep.stage == .failed
        let doneColor = theme.swiftUIColor("state-done", fallback: .green)
        let blockedColor = theme.swiftUIColor("state-blocked", fallback: .red)
        let meta = failed ? "" : ([prep.bytesSummary, prep.rateText, prep.stage == .downloading ? "Resumable" : nil].compactMap { $0 }).joined(separator: " · ")

        VStack(alignment: .leading, spacing: 8) {
            HStack(spacing: 8) {
                Image(systemName: failed ? "exclamationmark.triangle.fill" : "arrow.down.circle.fill")
                    .font(.system(size: 13)).foregroundStyle(failed ? blockedColor : p.accent)
                Text(headline).font(.system(size: theme.pointSize(.small), weight: .semibold)).foregroundStyle(p.text)
                Spacer(minLength: 6)
                if let eta = prep.etaText {
                    Text("\(eta) left").font(.system(size: theme.pointSize(.micro), weight: .semibold, design: .monospaced))
                        .monospacedDigit().foregroundStyle(p.accent)
                }
            }
            Text(detailLine).font(.system(size: theme.pointSize(.micro)))
                .foregroundStyle(failed ? blockedColor : p.secondaryText).fixedSize(horizontal: false, vertical: true)
            if !failed { SandboxProgressTrack(fraction: prep.fraction, height: 6) }
            HStack(spacing: 8) {
                if !meta.isEmpty {
                    Text(meta).font(.system(size: theme.pointSize(.micro), design: .monospaced))
                        .monospacedDigit().foregroundStyle(p.tertiaryText)
                }
                Spacer(minLength: 6)
                if failed {
                    Button("Restart Stack", action: onRestartStack).buttonStyle(.vesper(.primary))
                    Button("Logs", action: onShowLogs).buttonStyle(.vesper())
                } else if armed {
                    Label("Auto-start armed", systemImage: "checkmark.circle.fill")
                        .font(.system(size: theme.pointSize(.micro), weight: .semibold)).foregroundStyle(doneColor)
                        .padding(.horizontal, 8).padding(.vertical, 3).background(doneColor.opacity(0.15), in: Capsule())
                    Button("Cancel", action: onDisarm).buttonStyle(.plain)
                        .font(.system(size: theme.pointSize(.micro))).foregroundStyle(p.tertiaryText)
                }
            }
        }
        .padding(12)
        .background(theme.swiftUIColor("surface-sunken", fallback: p.background), in: RoundedRectangle(cornerRadius: 10, style: .continuous))
        .overlay(RoundedRectangle(cornerRadius: 10, style: .continuous).stroke(failed ? blockedColor.opacity(0.45) : p.accent.opacity(0.35)))
    }

    private var headline: String {
        switch prep.stage {
        case .downloading: prep.percentInt.map { "Almost ready — sandbox image at \($0)%" } ?? "Downloading sandbox image…"
        case .verifying: "Verifying sandbox image checksum…"
        case .warming: "Warming local sandbox runner…"
        case .failed: "Sandbox download failed"
        }
    }

    private var detailLine: String {
        if prep.stage == .failed { return prep.errorDetail ?? "Check your connection and disk space, then restart the stack." }
        return armed
            ? "Drafting is queued and will kick off automatically the moment the sandbox is ready."
            : "You beat the download! Click below to arm auto-draft — it starts the instant verification finishes."
    }
}

/// Option 3: Progress-filled CTA button in `WelcomeFirstPersonaStep` while waiting on the sandbox.
struct WizardQueueDraftButton: View {
    @Environment(\.vesperTheme) private var theme
    let prep: SandboxPrepState
    let armed: Bool
    let disabled: Bool
    let action: () -> Void

    var body: some View {
        let p = theme.palette
        let fraction = prep.fraction ?? (prep.stage == .verifying ? 1.0 : 0.9)
        let suffix = prep.etaText.map { " (\($0))" } ?? (prep.stage == .downloading ? prep.percentInt.map { " (\($0)%)" } ?? "" : "")
        Button(action: action) {
            ZStack {
                GeometryReader { geo in
                    ZStack(alignment: .leading) {
                        p.accent.opacity(0.28)
                        p.accent.opacity(0.85).frame(width: max(0, geo.size.width * min(1, max(0, fraction))))
                    }
                }
                HStack(spacing: 6) {
                    if armed { ProgressView().controlSize(.mini) }
                    Text(armed ? "Waiting for sandbox\(suffix)…" : "Queue & draft when ready\(suffix)")
                        .font(.system(size: theme.pointSize(.small), weight: .semibold)).foregroundStyle(p.text)
                }
                .padding(.horizontal, 12).padding(.vertical, 6)
            }
            .fixedSize(horizontal: true, vertical: true)
            .clipShape(RoundedRectangle(cornerRadius: 7, style: .continuous))
            .overlay(RoundedRectangle(cornerRadius: 7, style: .continuous).stroke(p.accent.opacity(0.8)))
            .opacity(disabled ? 0.5 : 1)
        }
        .buttonStyle(.plain)
        .disabled(disabled)
    }
}
