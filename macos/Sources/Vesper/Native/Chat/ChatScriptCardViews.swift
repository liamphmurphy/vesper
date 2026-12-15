import SwiftUI
import VesperCore

// Code Mode's `run_script` in the chat's turn cards: call by call while it runs in the working
// card, and as a compact, expandable detail under its step once the turn has finished.

/// The working card's script panel: each call the running script made, with its state and time.
struct ChatScriptLiveSectionView: View {
    @Environment(\.vesperTheme) private var theme

    let script: ChatScriptRun
    let now: Date
    let live: Bool

    @State private var showCode = false

    var body: some View {
        let p = theme.palette
        let elapsedMs = script.elapsedMs(nowEpoch: now.timeIntervalSince1970)

        VStack(alignment: .leading, spacing: 6) {
            HStack(spacing: 6) {
                Text(headline)
                    .font(.system(size: theme.pointSize(.small), weight: .medium, design: .monospaced))
                    .foregroundStyle(p.text)
                    .lineLimit(1)
                Spacer(minLength: 6)
                if let clock = script.clockLabel(nowEpoch: now.timeIntervalSince1970) {
                    Text(clock)
                        .font(.system(size: theme.pointSize(.micro), design: .monospaced))
                        .monospacedDigit()
                        .foregroundStyle(p.tertiaryText)
                }
            }

            HStack(spacing: 6) {
                Image(systemName: "curlybraces")
                    .font(.system(size: 10, weight: .semibold))
                    .foregroundStyle(p.accent)
                Text("Script")
                    .font(.system(size: theme.pointSize(.micro), weight: .semibold))
                    .foregroundStyle(p.secondaryText)
                Text("· \(script.summary())")
                    .font(.system(size: theme.pointSize(.micro), design: .monospaced))
                    .foregroundStyle(p.tertiaryText)
                Spacer(minLength: 4)
            }

            if !script.calls.isEmpty {
                VStack(alignment: .leading, spacing: 4) {
                    ForEach(script.calls) { call in
                        callRow(call, scriptElapsedMs: elapsedMs, palette: p)
                    }
                }
            }

            Divider()

            HStack(spacing: 6) {
                Text(footer)
                    .font(.system(size: theme.pointSize(.micro), design: .monospaced))
                    .foregroundStyle(p.tertiaryText)
                    .lineLimit(1)
                Spacer(minLength: 6)
                if !script.code.isEmpty {
                    Button {
                        withAnimation(.easeInOut(duration: 0.15)) { showCode.toggle() }
                    } label: {
                        HStack(spacing: 4) {
                            Text(showCode ? "Hide code" : "Show code")
                            Image(systemName: showCode ? "chevron.up" : "chevron.down")
                                .font(.system(size: 9, weight: .semibold))
                        }
                        .font(.system(size: theme.pointSize(.micro), weight: .medium))
                        .foregroundStyle(p.accent)
                    }
                    .buttonStyle(.plain)
                }
            }

            if showCode {
                ChatScriptCodeView(code: script.code, maxLines: 14)
            }
        }
    }

    private var headline: String {
        switch script.calls.count {
        case 0: "run_script"
        case 1: "run_script · 1 tool"
        case let n: "run_script · \(n) tools in parallel"
        }
    }

    private var footer: String {
        let count = script.calls.count
        guard let max = script.maxToolCalls else {
            return "Read-only tools · \(count) \(count == 1 ? "call" : "calls")"
        }
        return "Read-only tools · \(count) of \(max) calls"
    }

    private func callRow(_ call: ChatScriptCall, scriptElapsedMs: Int64?, palette p: NativePalette) -> some View {
        // Calls report only their start offset until they finish, so a running call's time is
        // measured against the script's own clock.
        let timing: String? = {
            if call.done { return call.durationMs.map { taScriptFormatMs(ms: $0) } }
            guard let scriptElapsedMs else { return "running" }
            return "running · \(taScriptFormatClock(ms: max(0, scriptElapsedMs - call.startedMs)))"
        }()

        return HStack(spacing: 7) {
            ChatScriptCallStatusIcon(call: call, live: live)
            Text(call.tool)
                .font(.system(size: theme.pointSize(.small), weight: call.done ? .regular : .medium, design: .monospaced))
                .foregroundStyle(call.done ? p.secondaryText : p.text)
                .lineLimit(1)
            if let args = call.args, !args.isEmpty {
                Text(args)
                    .font(.system(size: theme.pointSize(.micro), design: .monospaced))
                    .foregroundStyle(p.tertiaryText)
                    .lineLimit(1)
                    .truncationMode(.tail)
            }
            Spacer(minLength: 6)
            if let timing {
                Text(timing)
                    .font(.system(size: theme.pointSize(.micro), design: .monospaced))
                    .monospacedDigit()
                    .foregroundStyle(call.done ? p.tertiaryText : p.accent)
                    .lineLimit(1)
            }
        }
    }
}

/// What a finished script step adds under its row: the error that ended a failed script, or, for
/// one that returned, whether it read outside content and, on demand, its code, calls and result.
struct ChatScriptStepDetailView: View {
    @Environment(\.vesperTheme) private var theme
    @Environment(\.chatOpenScriptInspector) private var openScriptInspector

    let script: ChatScriptRun

    @State private var isExpanded = false

    var body: some View {
        let p = theme.palette
        if script.status.failed() {
            if let message = script.errorMessage() {
                Text(message)
                    .font(.system(size: theme.pointSize(.micro), design: .monospaced))
                    .foregroundStyle(theme.swiftUIColor("pill-blocked-fg", fallback: .red))
                    .lineLimit(2)
                    .textSelection(.enabled)
            }
        } else {
            VStack(alignment: .leading, spacing: 6) {
                Button {
                    withAnimation(.easeInOut(duration: 0.15)) { isExpanded.toggle() }
                } label: {
                    HStack(spacing: 6) {
                        if script.tainted {
                            ChatScriptUntrustedBadge(sources: script.taintSources)
                        }
                        Spacer(minLength: 6)
                        Image(systemName: isExpanded ? "chevron.up" : "chevron.down")
                            .font(.system(size: 9, weight: .semibold))
                            .foregroundStyle(p.tertiaryText)
                    }
                    .contentShape(Rectangle())
                }
                .buttonStyle(.plain)
                .help(isExpanded ? "Hide the script" : "Show the script and its calls")

                if isExpanded {
                    expandedBody(palette: p)
                }
            }
        }
    }

    private func expandedBody(palette p: NativePalette) -> some View {
        VStack(alignment: .leading, spacing: 8) {
            if !script.code.isEmpty {
                ChatScriptCodeView(code: script.code, maxLines: 5)
                    .overlay(alignment: .bottomTrailing) {
                        if let openScriptInspector {
                            Button("Open in Inspector") { openScriptInspector(script.id) }
                                .buttonStyle(.plain)
                                .font(.system(size: theme.pointSize(.micro), weight: .medium))
                                .foregroundStyle(p.accent)
                                .padding(.horizontal, 10)
                                .padding(.vertical, 8)
                        }
                    }
            }

            if !script.calls.isEmpty {
                FlowLayout(spacing: 6) {
                    ForEach(script.calls) { call in
                        callChip(call, palette: p)
                    }
                }
            }

            Text(footer)
                .font(.system(size: theme.pointSize(.micro), design: .monospaced))
                .foregroundStyle(p.tertiaryText)
                .lineLimit(1)
        }
        .padding(10)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(theme.swiftUIColor("surface-sunken", fallback: p.surface), in: RoundedRectangle(cornerRadius: 8))
        .overlay(RoundedRectangle(cornerRadius: 8).stroke(theme.swiftUIColor("border-subtle", fallback: p.border)))
    }

    private var footer: String {
        var parts: [String] = []
        if let bytes = script.resultBytes { parts.append("Returned \(taScriptFormatBytes(bytes: bytes))") }
        parts.append("\(script.logs.count) log \(script.logs.count == 1 ? "line" : "lines")")
        parts.append(script.truncated ? "truncated" : "not truncated")
        return parts.joined(separator: " · ")
    }

    private func callChip(_ call: ChatScriptCall, palette p: NativePalette) -> some View {
        let untrusted = script.isUntrusted(tool: call.tool)
        let dotColor = call.ok
            ? theme.swiftUIColor("state-done", fallback: .green)
            : theme.swiftUIColor("pill-blocked-fg", fallback: .red)
        let stroke = untrusted
            ? theme.swiftUIColor("state-progress", fallback: .orange)
            : theme.swiftUIColor("border-subtle", fallback: p.border)

        return HStack(spacing: 5) {
            Circle()
                .fill(dotColor)
                .frame(width: 5, height: 5)
            Text(call.tool)
                .foregroundStyle(p.secondaryText)
            if let durationMs = call.durationMs {
                Text(taScriptFormatMs(ms: durationMs))
                    .monospacedDigit()
                    .foregroundStyle(p.tertiaryText)
            }
        }
        .font(.system(size: max(9, theme.pointSize(.micro) - 0.5), design: .monospaced))
        .lineLimit(1)
        .padding(.horizontal, 8)
        .padding(.vertical, 3)
        .background(p.secondaryText.opacity(0.07), in: Capsule())
        .overlay(Capsule().stroke(stroke, lineWidth: 1))
        .help(call.error ?? (untrusted ? "Returned content from outside your workspace" : call.tool))
    }
}
