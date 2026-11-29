import SwiftUI
import VesperCore

// MARK: - Active Co-Pilot Banner

/// Slim, high-craft status and control bar shown directly above a tab's `WKWebView`
/// whenever Co-Pilot Browser Mode is enabled on that tab.
struct BrowserCoPilotBanner: View {
    @Environment(\.vesperTheme) private var theme
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    let state: BrowserCoPilotState
    let statusText: String?
    let onTakeOver: () -> Void
    let onResume: () -> Void
    let onOpenChat: () -> Void
    let onStop: () -> Void

    @State private var pulse = false

    private var isCaptchaPause: Bool {
        state.paused && state.pauseReason.lowercased() == "captcha"
    }

    private var indicatorColor: Color {
        if isCaptchaPause { return .red }
        if state.paused { return .orange }
        return theme.palette.accent
    }

    private var subtitle: String {
        if isCaptchaPause {
            return "Paused — CAPTCHA detected, please solve directly"
        }
        if state.paused {
            return "Paused — you have control"
        }
        if let statusText, !statusText.isEmpty {
            return statusText
        }
        return "Ready for persona actions"
    }

    var body: some View {
        HStack(spacing: 10) {
            ZStack {
                if !state.paused && !reduceMotion {
                    Circle()
                        .fill(indicatorColor.opacity(0.32))
                        .frame(width: 14, height: 14)
                        .scaleEffect(pulse ? 1.35 : 0.75)
                        .opacity(pulse ? 0.0 : 0.9)
                        .animation(.easeOut(duration: 1.35).repeatForever(autoreverses: false), value: pulse)
                }
                Circle()
                    .fill(indicatorColor)
                    .frame(width: 8, height: 8)
            }
            .frame(width: 14, height: 14)
            .onAppear { pulse = true }

            HStack(spacing: 6) {
                Text(state.paused ? "Co-Pilot paused" : "Co-Pilot active")
                    .font(.system(size: 11.5, weight: .semibold))
                    .foregroundStyle(theme.palette.text)

                if !state.chatTitle.isEmpty {
                    Text("·")
                        .foregroundStyle(theme.palette.tertiaryText)
                    Text(state.chatTitle)
                        .font(.system(size: 11.5, weight: .medium))
                        .foregroundStyle(theme.palette.secondaryText)
                        .lineLimit(1)
                }

                Text("·")
                    .foregroundStyle(theme.palette.tertiaryText)

                Text(subtitle)
                    .font(.system(size: 11.5))
                    .foregroundStyle(isCaptchaPause ? Color.red : (state.paused ? Color.orange : theme.palette.secondaryText))
                    .lineLimit(1)
            }

            Spacer(minLength: 8)

            HStack(spacing: 6) {
                if state.paused {
                    Button {
                        onResume()
                    } label: {
                        Label("Resume Co-Pilot", systemImage: "play.fill")
                            .font(.system(size: 11, weight: .semibold))
                    }
                    .buttonStyle(.borderedProminent)
                    .tint(theme.palette.accent)
                    .controlSize(.small)
                } else {
                    Button {
                        onTakeOver()
                    } label: {
                        Label("Take Over", systemImage: "hand.raised.fill")
                            .font(.system(size: 11, weight: .semibold))
                    }
                    .buttonStyle(.borderedProminent)
                    .tint(.orange)
                    .controlSize(.small)
                }

                Button("Open Chat") {
                    onOpenChat()
                }
                .controlSize(.small)

                Button("Stop") {
                    onStop()
                }
                .controlSize(.small)
            }
        }
        .padding(.horizontal, 12)
        .padding(.vertical, 6)
        .background(
            indicatorColor.opacity(state.paused ? 0.12 : 0.10)
                .overlay(alignment: .bottom) {
                    Rectangle()
                        .fill(indicatorColor.opacity(0.32))
                        .frame(height: 1)
                }
        )
    }
}

// MARK: - High-Impact Action Approval Gate Bar

/// Unmistakable amber/red approval bar shown right below `BrowserCoPilotBanner` whenever
/// a Co-Pilot command for this tab is waiting on human approval (`status == "awaiting_approval"`).
struct BrowserCoPilotActionGateBar: View {
    @Environment(\.vesperTheme) private var theme

    let command: BrowserCoPilotCommand
    let onApprove: () -> Void
    let onDeny: () -> Void
    let onTakeOver: () -> Void

    private var gateMeta: (title: String, icon: String, tint: String) {
        BrowserCoPilotLogic.gateDescription(reason: command.gateReason, summary: command.gateSummary)
    }

    private var tintColor: Color {
        gateMeta.tint == "red" ? .red : .orange
    }

    var body: some View {
        HStack(spacing: 10) {
            HStack(spacing: 5) {
                Image(systemName: gateMeta.icon)
                    .font(.system(size: 11, weight: .semibold))
                Text(gateMeta.title)
                    .font(.system(size: 11, weight: .bold))
            }
            .foregroundStyle(.white)
            .padding(.horizontal, 7)
            .padding(.vertical, 3)
            .background(Capsule().fill(tintColor))

            VStack(alignment: .leading, spacing: 1) {
                Text(command.gateSummary.isEmpty ? "Approve \(command.kind) action?" : command.gateSummary)
                    .font(.system(size: 11.5, weight: .semibold))
                    .foregroundStyle(theme.palette.text)
                    .lineLimit(2)
                HStack(spacing: 6) {
                    Text("Action: \(command.kind)")
                        .font(.system(size: 10, weight: .medium))
                        .foregroundStyle(theme.palette.secondaryText)
                    if let markId = command.markId {
                        Text("· Element [\(markId)]")
                            .font(.system(size: 10, weight: .medium).monospacedDigit())
                            .foregroundStyle(theme.palette.secondaryText)
                    }
                }
            }

            Spacer(minLength: 8)

            HStack(spacing: 6) {
                Button("Take Over") {
                    onTakeOver()
                }
                .controlSize(.small)

                Button("Deny") {
                    onDeny()
                }
                .controlSize(.small)

                Button {
                    onApprove()
                } label: {
                    Text("Approve & Run")
                        .font(.system(size: 11, weight: .semibold))
                }
                .buttonStyle(.borderedProminent)
                .tint(tintColor)
                .controlSize(.small)
            }
        }
        .padding(.horizontal, 12)
        .padding(.vertical, 8)
        .background(
            tintColor.opacity(0.14)
                .overlay(alignment: .bottom) {
                    Rectangle()
                        .fill(tintColor.opacity(0.45))
                        .frame(height: 1)
                }
        )
    }
}

// MARK: - Per-Tab Co-Pilot Popover Section

/// Per-tab Co-Pilot delegation control embedded in the Co-Pilot and Share popovers.
/// Strictly scoped to `tab` (never global) and automatically disabled on private tabs
/// or never-share sites.
struct BrowserCoPilotPopoverSection: View {
    @Environment(\.vesperTheme) private var theme

    let store: BrowserStore
    let tab: BrowserTabSession
    let companionChatId: String?
    @Binding var selectedTarget: String
    let onOpenChat: (String) -> Void
    let onDismissPopover: () -> Void

    @State private var isUpdating = false

    private var shareCheck: BrowserPageShareCheck {
        store.pageShareCheck(for: tab)
    }

    private var isEnabled: Bool {
        tab.coPilotState?.enabled == true
    }

    private func resolveTarget() -> (chatId: String?, personaId: String?) {
        if let activeShare = tab.activeShare, selectedTarget == "active_share" {
            return (activeShare.chatId, nil)
        }
        if selectedTarget == "companion" {
            if let companionChatId { return (companionChatId, nil) }
            let def = store.extensionConfig.personas.first(where: \.isDefault) ?? store.extensionConfig.personas.first
            return (nil, def?.id)
        }
        if selectedTarget.hasPrefix("chat:") {
            return (String(selectedTarget.dropFirst(5)), nil)
        }
        if selectedTarget.hasPrefix("persona:") {
            return (nil, String(selectedTarget.dropFirst(8)))
        }
        if let activeShare = tab.activeShare {
            return (activeShare.chatId, nil)
        }
        return (companionChatId, nil)
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            HStack(spacing: 6) {
                Image(systemName: "cursorarrow.click.badge.clock")
                    .font(.system(size: 12, weight: .semibold))
                    .foregroundStyle(isEnabled ? theme.palette.accent : theme.palette.secondaryText)
                Text("Co-Pilot Browser Mode")
                    .font(.system(size: 12.5, weight: .semibold))
                Spacer()
                Text("This tab only")
                    .font(.system(size: 10, weight: .medium))
                    .foregroundStyle(.secondary)
                    .padding(.horizontal, 6)
                    .padding(.vertical, 2)
                    .background(Capsule().fill(theme.palette.surface))
            }

            if !shareCheck.ok {
                HStack(alignment: .top, spacing: 6) {
                    Image(systemName: "hand.raised.fill")
                        .font(.system(size: 11))
                        .foregroundStyle(.orange)
                        .padding(.top, 1)
                    Text(shareCheck.reason ?? "Co-Pilot is unavailable on private tabs and never-share sites.")
                        .font(.system(size: 11))
                        .foregroundStyle(.secondary)
                }
            } else {
                if !isEnabled {
                    Picker("Target chat", selection: $selectedTarget) {
                        if let activeShare = tab.activeShare {
                            Text("Shared chat: \(activeShare.chatTitle.isEmpty ? "Current Share" : activeShare.chatTitle)")
                                .tag("active_share")
                        }
                        Text(companionChatId != nil ? "Current Companion Chat" : "New Companion Chat")
                            .tag("companion")
                        ForEach(store.extensionConfig.personas) { p in
                            Text("New chat with \(p.name)").tag("persona:\(p.id)")
                        }
                        if !store.extensionConfig.chats.isEmpty {
                            Divider()
                            ForEach(store.extensionConfig.chats.prefix(8)) { c in
                                Text(c.title.isEmpty ? "Untitled chat" : c.title).tag("chat:\(c.id)")
                            }
                        }
                    }
                    .labelsHidden()
                    .controlSize(.small)
                }

                Toggle(isOn: Binding(
                    get: { isEnabled },
                    set: { next in
                        guard !isUpdating else { return }
                        isUpdating = true
                        Task {
                            defer { isUpdating = false }
                            if next {
                                let (chatId, personaId) = resolveTarget()
                                await store.enableCoPilot(for: tab, chatId: chatId, personaId: personaId)
                            } else {
                                await store.disableCoPilot(for: tab, reason: "person")
                            }
                        }
                    }
                )) {
                    VStack(alignment: .leading, spacing: 1) {
                        Text("Delegate this tab (Co-Pilot)")
                            .font(.system(size: 12, weight: .semibold))
                        Text("Lets the persona observe markers, click, and fill forms on this tab. Submits, uploads, and external links require your approval.")
                            .font(.system(size: 10.5))
                            .foregroundStyle(.secondary)
                    }
                }
                .toggleStyle(.switch)
                .controlSize(.small)
                .disabled(isUpdating || (!tab.hasLoadedPage && !isEnabled))

                if let state = tab.coPilotState, state.enabled {
                    HStack(spacing: 6) {
                        if state.paused {
                            Button("Resume Co-Pilot") {
                                Task { await store.takeOverCoPilot(for: tab, resume: true) }
                            }
                            .buttonStyle(.borderedProminent)
                            .tint(theme.palette.accent)
                            .controlSize(.small)
                        } else {
                            Button("Take Over") {
                                Task { await store.takeOverCoPilot(for: tab, resume: false) }
                            }
                            .buttonStyle(.borderedProminent)
                            .tint(.orange)
                            .controlSize(.small)
                        }
                        Spacer()
                        Button("Open Chat") {
                            onOpenChat(state.chatId)
                            onDismissPopover()
                        }
                        .buttonStyle(.link)
                        .font(.system(size: 11))
                    }
                }
            }
        }
        .padding(9)
        .background(
            RoundedRectangle(cornerRadius: 8)
                .fill(isEnabled ? theme.palette.accent.opacity(0.08) : theme.palette.surface.opacity(0.75))
                .overlay(
                    RoundedRectangle(cornerRadius: 8)
                        .stroke(isEnabled ? theme.palette.accent.opacity(0.35) : theme.palette.border.opacity(0.45), lineWidth: 1)
                )
        )
    }
}
