import SwiftUI
import VesperCore

// MARK: - Shared plumbing

/// Keeps `getChatExecution` loaded and observed while the modified view is on screen.
private struct ChatExecutionObserver: ViewModifier {
    @Environment(NativeScreenContext.self) private var context
    let chatId: String
    @State private var watched: QueryKey?

    func body(content: Content) -> some View {
        content
            .task(id: chatId) {
                if let watched { context.store.stopObserving(watched) }
                let req = API.getChatExecution(id: chatId)
                context.store.observe(req)
                context.store.load(req)
                watched = req.key
            }
            .onDisappear {
                if let watched { context.store.stopObserving(watched) }
                watched = nil
            }
    }
}

extension View {
    func observingChatExecution(chatId: String) -> some View {
        modifier(ChatExecutionObserver(chatId: chatId))
    }
}

extension NativeScreenContext {
    /// The chat's execution settings once loaded (views observe them with `observingChatExecution`).
    func chatExecution(_ chatId: String) -> API.ChatExecution? {
        store.entry(API.getChatExecution(id: chatId)).data
    }
}

enum ChatExecutionActions {
    static let invalidation = QueryInvalidation(resources: ["chats", "execution", "execution-proposals"])

    /// Applies an execution update and refreshes. Returns an error message on failure.
    @MainActor
    static func update(_ context: NativeScreenContext, chatId: String, body: API.ChatExecutionUpdate) async -> String? {
        do {
            let updated = try await context.store.mutate(
                API.updateChatExecution(id: chatId, body: body),
                invalidating: invalidation
            )
            context.store.setData(updated, for: API.getChatExecution(id: chatId))
            return nil
        } catch {
            return (error as? APIError)?.userMessage ?? error.localizedDescription
        }
    }
}

/// Segmented "Ask each time | Allow all".
struct HostApprovalModePicker: View {
    @Binding var mode: API.HostApprovalMode
    var body: some View {
        Picker("Tool approvals", selection: $mode) {
            Text("Ask each time").tag(API.HostApprovalMode.prompt)
            Text("Allow all").tag(API.HostApprovalMode.yolo)
        }
        .pickerStyle(.segmented)
        .labelsHidden()
        .controlSize(.small)
    }
}

/// Green "Online" / grey "Offline" status for a host node.
struct HostNodeStatusLabel: View {
    @Environment(\.vesperTheme) private var theme
    let online: Bool
    var body: some View {
        HStack(spacing: 4) {
            Circle()
                .fill(online ? theme.swiftUIColor("state-done", fallback: .green) : theme.palette.tertiaryText)
                .frame(width: 6, height: 6)
            Text(online ? "Online" : "Offline")
                .font(.system(size: theme.pointSize(.micro), weight: .medium))
                .foregroundStyle(theme.palette.secondaryText)
        }
    }
}

// MARK: - Header pill + menu

struct ChatExecutionHeaderPill: View {
    @Environment(NativeScreenContext.self) private var context
    @Environment(\.vesperTheme) private var theme

    let session: API.ChatSession
    @State private var showWhyLocked = false

    var body: some View {
        Group {
            if let exec = context.chatExecution(session.id) {
                menu(exec)
            } else {
                Color.clear.frame(width: 0, height: 0)
            }
        }
        .observingChatExecution(chatId: session.id)
    }

    private func menu(_ exec: API.ChatExecution) -> some View {
        let spaceName = session.space?.name ?? "this Space"
        let state = ChatExecutionDisplay.menuState(for: exec, spaceName: spaceName)
        return Menu {
            Section("Run this chat on") {
                Toggle(isOn: Binding(get: { !state.hostChecked && !state.containedChecked }, set: { _ in apply(.init(backend: .microvm)) })) {
                    Text("microVM · \(state.microvmSubtitle)")
                }
                Toggle(isOn: Binding(get: { state.hostChecked }, set: { _ in apply(.init(backend: .host)) })) {
                    Text("\(state.hostTitle) · Your files, apps and Keychain")
                }
                .disabled(!state.hostEnabled)
                Toggle(isOn: Binding(get: { state.containedChecked }, set: { _ in apply(.init(backend: .contained)) })) {
                    Text("\(state.containedTitle) · Sandboxed, workspace only")
                }
                .disabled(!state.containedEnabled)
                if let caption = state.hostDisabledCaption {
                    Button(caption) {}.disabled(true)
                }
            }
            Divider()
            Menu("Tool approvals") {
                Picker("Tool approvals", selection: Binding(
                    get: { exec.approvalMode },
                    set: { apply(.init(approvalMode: $0)) }
                )) {
                    Text("Ask each time").tag(API.HostApprovalMode.prompt)
                    Text("Allow all").tag(API.HostApprovalMode.yolo)
                }
                .pickerStyle(.inline)
            }
            if state.showsAllows {
                Divider()
                Menu(state.allowsTitle) {
                    ForEach(state.allows, id: \.label) { row in
                        Button(row.removeTitle) { apply(.init(removeHostToolAllows: [row.label])) }
                    }
                    if state.allows.isEmpty {
                        Text("Nothing allowed yet").foregroundStyle(.secondary)
                    }
                    Divider()
                    ForEach(state.allowNotes, id: \.self) { note in
                        Text(note)
                    }
                    if state.showsRemoveAll {
                        Divider()
                        Button(state.removeAllTitle, role: .destructive) { apply(.init(clearHostToolAllows: true)) }
                    }
                }
            }
            if state.showsUseSpaceDefault {
                Button(state.useSpaceDefaultTitle) { apply(.init(backend: .default)) }
            }
            if let space = session.space {
                Divider()
                Button("Execution settings for \(space.name)…") { context.navigate("/spaces/\(space.id)") }
            }
            if state.showsWhyLocked {
                Button("Why is this locked?") { showWhyLocked = true }
            }
        } label: {
            pillLabel(ChatExecutionDisplay.pill(for: exec))
        }
        .menuStyle(.button)
        .buttonStyle(.plain)
        .menuIndicator(.hidden)
        .fixedSize()
        .help(exec.backend == .contained ? "This chat runs in a sandbox on your machine. Click to change." : exec.backend == .host ? "This chat runs on your machine. Click to change." : "This chat runs in an isolated microVM. Click to change.")
        .alert("Host is locked in \(spaceName)", isPresented: $showWhyLocked) {
            Button("OK", role: .cancel) {}
        } message: {
            Text("This Space never allows host. Every chat here runs in an isolated microVM and personas can\u{2019}t ask to switch. Change it in the Space\u{2019}s execution settings.")
        }
    }

    private func pillLabel(_ pill: ChatExecutionDisplay.Pill) -> some View {
        let p = theme.palette
        return HStack(spacing: 5) {
            Image(systemName: pill.isContained ? "lock.shield" : pill.isHost ? "laptopcomputer" : "shield")
                .font(.system(size: 10, weight: .medium))
            Text(pill.label)
                .font(.system(size: theme.pointSize(.micro), weight: .medium))
                .lineLimit(1)
            if pill.locked {
                Image(systemName: "lock.fill").font(.system(size: 8.5))
            }
        }
        .foregroundStyle(pill.isHost ? HostTone.text(theme) : p.secondaryText)
        .padding(.horizontal, 8)
        .padding(.vertical, 3)
        .background(pill.isHost ? HostTone.fill(theme) : p.surface, in: Capsule())
        .overlay(Capsule().stroke(pill.isHost ? HostTone.stroke(theme) : p.border, lineWidth: 1))
        .contentShape(Capsule())
    }

    private func apply(_ body: API.ChatExecutionUpdate) {
        let chatId = session.id
        Task {
            if let message = await ChatExecutionActions.update(context, chatId: chatId, body: body) {
                context.showToast(ToastItemModel(id: "chat.execution", title: message, tone: .error))
            }
        }
    }
}

// MARK: - Above the composer: waiting card

struct ChatExecutionComposerAccessory: View {
    @Environment(NativeScreenContext.self) private var context
    @Environment(\.vesperTheme) private var theme

    let chatId: String
    let onCancelMessage: @MainActor () async -> Void
    @State private var busy = false

    var body: some View {
        Group {
            if let exec = context.chatExecution(chatId), exec.waitingForHost {
                waitingCard(exec)
                    .frame(maxWidth: .infinity, alignment: .leading)
            } else {
                Color.clear.frame(width: 0, height: 0)
            }
        }
        .observingChatExecution(chatId: chatId)
    }

    private func waitingCard(_ exec: API.ChatExecution) -> some View {
        let p = theme.palette
        let queued = exec.waitingSince.map { APIDate.shortAgo($0) }.flatMap { $0.isEmpty ? nil : $0 }
        return HStack(alignment: .top, spacing: 10) {
            ZStack {
                Circle().fill(p.surface)
                Circle().stroke(p.border)
                Image(systemName: "laptopcomputer")
                    .font(.system(size: 13))
                    .foregroundStyle(p.secondaryText)
            }
            .frame(width: 30, height: 30)
            VStack(alignment: .leading, spacing: 4) {
                HStack(spacing: 6) {
                    Text("Waiting for \(ChatExecutionDisplay.nodeName(exec.hostNode))")
                        .font(.system(size: theme.pointSize(.body), weight: .semibold))
                        .foregroundStyle(p.text)
                    if let queued {
                        Text("Queued \(queued)\(queued == "now" ? "" : " ago")")
                            .font(.system(size: theme.pointSize(.micro)))
                            .foregroundStyle(p.tertiaryText)
                    }
                }
                Text("This chat runs on host, and \(ChatExecutionDisplay.nodeName(exec.hostNode)) is asleep or offline. Your message runs as soon as it\u{2019}s back.")
                    .font(.system(size: theme.pointSize(.small)))
                    .foregroundStyle(p.secondaryText)
                    .fixedSize(horizontal: false, vertical: true)
                HStack(spacing: 10) {
                    Button("Run in microVM instead") { runInMicroVM() }
                        .buttonStyle(.vesper(.outline))
                        .disabled(busy)
                    Button("Cancel message") { Task { await onCancelMessage() } }
                        .buttonStyle(.plain)
                        .foregroundStyle(p.secondaryText)
                        .font(.system(size: theme.pointSize(.small), weight: .medium))
                }
                .padding(.top, 2)
            }
            Spacer(minLength: 0)
        }
        .padding(12)
        .background(theme.swiftUIColor("surface-sunken", fallback: p.surface), in: RoundedRectangle(cornerRadius: 10))
        .overlay(RoundedRectangle(cornerRadius: 10).stroke(p.border))
        .padding(.horizontal, 14)
    }

    private func runInMicroVM() {
        guard !busy else { return }
        busy = true
        Task {
            do {
                let updated = try await context.store.mutate(
                    API.runPendingTurnInMicroVM(id: chatId),
                    invalidating: ChatExecutionActions.invalidation
                )
                context.store.setData(updated, for: API.getChatExecution(id: chatId))
            } catch {
                context.showToast(ToastItemModel(id: "chat.execution", title: (error as? APIError)?.userMessage ?? error.localizedDescription, tone: .error))
            }
            busy = false
        }
    }
}

// MARK: - Persona proposal card

struct ChatExecutionProposalCardView: View {
    @Environment(NativeScreenContext.self) private var context
    @Environment(\.vesperTheme) private var theme

    let chatId: String
    let proposal: API.ExecutionBackendProposal
    @State private var busy = false
    @State private var errorMessage: String?
    @State private var mode: API.HostApprovalMode

    init(chatId: String, proposal: API.ExecutionBackendProposal) {
        self.chatId = chatId
        self.proposal = proposal
        self._mode = State(initialValue: proposal.approvalMode)
    }

    var body: some View {
        if proposal.state == .pending {
            pendingCard
        } else {
            compactCard
        }
    }

    private var pendingCard: some View {
        let p = theme.palette
        let node = proposal.hostNode
        let contained = proposal.backend == .contained
        return VStack(alignment: .leading, spacing: 12) {
            HStack(alignment: .top, spacing: 10) {
                ZStack {
                    Circle().fill(HostTone.fill(theme))
                    Circle().stroke(HostTone.stroke(theme))
                    Image(systemName: "laptopcomputer")
                        .font(.system(size: 14))
                        .foregroundStyle(HostTone.text(theme))
                }
                .frame(width: 32, height: 32)
                VStack(alignment: .leading, spacing: 2) {
                    Text(contained ? ChatExecutionDisplay.containedProposalTitle(node) : ChatExecutionDisplay.proposalTitle(node))
                        .font(.system(size: theme.pointSize(.body), weight: .semibold))
                        .foregroundStyle(p.text)
                    Text("\(proposal.proposedBy?.name ?? "A persona") is asking for \(contained ? "sandboxed host" : "host") access · waiting for you")
                        .font(.system(size: theme.pointSize(.small)))
                        .foregroundStyle(p.secondaryText)
                }
            }

            if !proposal.reason.isEmpty {
                VStack(alignment: .leading, spacing: 4) {
                    sectionLabel("REASON")
                    HStack(alignment: .top, spacing: 8) {
                        RoundedRectangle(cornerRadius: 1.5).fill(HostTone.stroke(theme)).frame(width: 3)
                        Text(proposal.reason)
                            .font(.system(size: theme.pointSize(.small)))
                            .foregroundStyle(p.text)
                            .fixedSize(horizontal: false, vertical: true)
                            .textSelection(.enabled)
                    }
                    .fixedSize(horizontal: false, vertical: true)
                }
            }

            HStack(spacing: 8) {
                sectionLabel("RUNS ON")
                Spacer(minLength: 4)
                Image(systemName: "laptopcomputer")
                    .font(.system(size: 11))
                    .foregroundStyle(HostTone.text(theme))
                Text(ChatExecutionDisplay.nodeName(node))
                    .font(.system(size: theme.pointSize(.small), weight: .medium))
                    .foregroundStyle(p.text)
                if let node { HostNodeStatusLabel(online: node.online) }
            }

            VStack(alignment: .leading, spacing: 4) {
                sectionLabel("WHAT CHANGES")
                if contained {
                    changeRow("+", "Runs on your Mac, limited to this chat\u{2019}s workspace and toolchains")
                    changeRow("–", "Network only through an allowlisting proxy")
                    changeRow("–", "No access to your other files or Keychain")
                } else {
                    changeRow("+", "Can read and change your files and run your apps")
                    changeRow("+", "Uses your Keychain and installed tools")
                    changeRow("–", "No Docker, services or Nix")
                }
                changeRow("–", "Starts a new session; recent messages carry over")
            }

            VStack(alignment: .leading, spacing: 4) {
                sectionLabel("TOOL APPROVALS")
                HostApprovalModePicker(mode: $mode)
            }

            if let errorMessage {
                Text(errorMessage)
                    .font(.system(size: theme.pointSize(.small)))
                    .foregroundStyle(theme.swiftUIColor("pill-blocked-fg", fallback: .red))
            }

            Divider()
            HStack(spacing: 8) {
                Text("Takes effect on the next turn. Switch back any time.")
                    .font(.system(size: theme.pointSize(.micro)))
                    .foregroundStyle(p.tertiaryText)
                    .fixedSize(horizontal: false, vertical: true)
                Spacer(minLength: 8)
                Button("Not now") { decide(.decline) }
                    .buttonStyle(.vesper(.outline))
                    .disabled(busy)
                Button(contained ? ChatExecutionDisplay.runContainedButtonLabel(node) : ChatExecutionDisplay.runButtonLabel(node)) { decide(.approve) }
                    .buttonStyle(.vesper(.primary))
                    .disabled(busy)
            }
        }
        .padding(14)
        .background(HostTone.fill(theme).opacity(theme.mode == .dark ? 0.5 : 0.45), in: RoundedRectangle(cornerRadius: 12))
        .background(theme.swiftUIColor("surface-sunken", fallback: p.surface), in: RoundedRectangle(cornerRadius: 12))
        .overlay(RoundedRectangle(cornerRadius: 12).stroke(HostTone.stroke(theme)))
    }

    /// Decided or superseded: one line.
    private var compactCard: some View {
        let p = theme.palette
        let approved = proposal.state == .approved
        let label: String = {
            let who = proposal.proposedBy?.name ?? "A persona"
            switch proposal.state {
            case .approved: return "\(proposal.backend == .contained ? "Sandboxed host" : "Host") access approved · \(ChatExecutionDisplay.nodeName(proposal.hostNode))"
            case .declined: return "Host request from \(who) declined"
            default: return "Host request from \(who) superseded"
            }
        }()
        return HStack(spacing: 6) {
            Image(systemName: approved ? "laptopcomputer" : "shield")
                .font(.system(size: 11))
            Text(label).font(.system(size: theme.pointSize(.small), weight: .medium))
        }
        .foregroundStyle(approved ? HostTone.text(theme) : p.secondaryText)
        .padding(.horizontal, 10)
        .padding(.vertical, 6)
        .background(approved ? HostTone.fill(theme) : p.surface, in: RoundedRectangle(cornerRadius: 8))
        .overlay(RoundedRectangle(cornerRadius: 8).stroke(approved ? HostTone.stroke(theme) : p.border))
    }

    private func sectionLabel(_ text: String) -> some View {
        Text(text)
            .font(.system(size: 10, weight: .semibold))
            .foregroundStyle(theme.palette.tertiaryText)
    }

    private func changeRow(_ sign: String, _ text: String) -> some View {
        HStack(alignment: .firstTextBaseline, spacing: 6) {
            Text(sign)
                .font(.system(size: theme.pointSize(.small), weight: .semibold, design: .monospaced))
                .foregroundStyle(sign == "+" ? theme.swiftUIColor("state-done", fallback: .green) : theme.palette.tertiaryText)
                .frame(width: 10)
            Text(text)
                .font(.system(size: theme.pointSize(.small)))
                .foregroundStyle(theme.palette.text)
        }
    }

    private func decide(_ decision: API.DecideExecutionBackendProposalBody.Decision) {
        guard !busy else { return }
        busy = true
        errorMessage = nil
        Task {
            do {
                _ = try await context.store.mutate(
                    API.decideExecutionBackendProposal(
                        id: chatId,
                        proposalId: proposal.id,
                        body: API.DecideExecutionBackendProposalBody(
                            approvalMode: decision == .approve ? mode : nil,
                            decision: decision
                        )
                    ),
                    invalidating: ChatExecutionActions.invalidation
                )
            } catch {
                errorMessage = (error as? APIError)?.userMessage ?? error.localizedDescription
            }
            busy = false
        }
    }
}
