import SwiftUI
import VesperCore

// MARK: - Aggregated Proposals & Canvases Section

struct ChatProposalsSectionView: View {
    let chatId: String
    let approvals: [API.Approval]
    var connectorApprovals: [API.ConnectorApproval] = []
    var secretApprovals: [API.ApiSecretApproval] = []
    var vmDepRequests: [API.VMDependencyRequest] = []
    var connectorProposals: [API.ConnectorProposal] = []
    let secretProposals: [API.ApiSecretProposal]
    let personaProposals: [API.PersonaProposal]
    let characterProposals: [API.PersonaCharacterProposal]
    var prGateProposals: [API.PRGateProposal] = []
    var executionProposals: [API.ExecutionBackendProposal] = []
    /// The chat's execution settings; a host chat's tool approvals show amber.
    var execution: API.ChatExecution? = nil
    var skillMiningJobs: [SkillMiningJob] = []
    var skillProposals: [SkillProposal] = []
    var onSkillProposalsChanged: (@MainActor () -> Void)? = nil
    var calendarProposals: [CalendarProposal] = []
    let canvases: [API.ChatCanvasSummary]

    private var visibleVMDepRequests: [API.VMDependencyRequest] {
        VMDepsDisplay.visibleChatRequests(vmDepRequests)
    }

    private var activeSkillMiningJobs: [SkillMiningJob] {
        skillMiningJobs.filter(\.isActive)
    }

    private var hasAny: Bool {
        !approvals.isEmpty || !connectorApprovals.isEmpty || !secretApprovals.isEmpty
            || !visibleVMDepRequests.isEmpty
            || !connectorProposals.isEmpty || !secretProposals.isEmpty
            || !personaProposals.isEmpty || !characterProposals.isEmpty
            || !prGateProposals.isEmpty
            || !executionProposals.isEmpty
            || !activeSkillMiningJobs.isEmpty
            || !skillProposals.isEmpty
            || !calendarProposals.isEmpty
            || !canvases.isEmpty
    }

    var body: some View {
        if hasAny {
            VStack(alignment: .leading, spacing: 10) {
                ForEach(approvals, id: \.id) { approval in
                    ChatToolApprovalCardView(approval: approval, hostExecution: execution?.currentBackend.map { $0 != .microvm } == true ? execution : nil)
                }
                ForEach(connectorApprovals, id: \.id) { approval in
                    ChatConnectorApprovalCardView(approval: approval)
                }
                ForEach(secretApprovals, id: \.id) { approval in
                    ChatSecretApprovalCardView(approval: approval)
                }
                ForEach(visibleVMDepRequests, id: \.id) { req in
                    ChatVMDependencyCardView(request: req)
                }
                ForEach(connectorProposals, id: \.id) { proposal in
                    ChatConnectorProposalCardView(proposal: proposal)
                }
                ForEach(secretProposals, id: \.id) { proposal in
                    ChatSecretProposalCardView(proposal: proposal)
                }
                ForEach(personaProposals, id: \.id) { proposal in
                    ChatPersonaProposalCardView(chatId: chatId, proposal: proposal)
                }
                ForEach(characterProposals, id: \.id) { proposal in
                    ChatPersonaCharacterProposalCardView(chatId: chatId, proposal: proposal)
                }
                ForEach(prGateProposals, id: \.id) { proposal in
                    ChatPRGateProposalCardView(chatId: chatId, proposal: proposal)
                }
                ForEach(executionProposals, id: \.id) { proposal in
                    ChatExecutionProposalCardView(chatId: chatId, proposal: proposal)
                }
                ForEach(activeSkillMiningJobs) { job in
                    ChatSkillLearningBannerView(job: job)
                }
                ForEach(skillProposals) { proposal in
                    ChatSkillProposalCardView(proposal: proposal) {
                        onSkillProposalsChanged?()
                    }
                }
                if !calendarProposals.isEmpty {
                    ChatCalendarProposalsCardView(chatId: chatId, proposals: calendarProposals)
                }
                if !canvases.isEmpty {
                    ChatCanvasesStripView(chatId: chatId, canvases: canvases)
                }
            }
        }
    }
}

// MARK: - Tool Approval Card

private struct ChatApprovalPanel: ViewModifier {
    @Environment(\.vesperTheme) private var theme
    var pending = true

    func body(content: Content) -> some View {
        let shape = RoundedRectangle(cornerRadius: 10)
        let warm = theme.swiftUIColor("state-human", fallback: .orange)
        content
            .padding(12)
            .frame(maxWidth: .infinity, alignment: .leading)
            .background(warm.opacity(pending ? 0.09 : 0), in: shape)
            .background(theme.palette.surface, in: shape)
            .overlay(shape.strokeBorder(pending ? warm.opacity(0.45) : theme.palette.border))
    }
}

/// A retry is the original button with its scope still visible. No separate
/// mutation path can bypass authentication or turn a denial into an approval.
enum ChatApprovalAction: Equatable {
    case deny, once, inChat, allInChat, always

    func label(_ title: String, retrying failed: Self?) -> String {
        self == failed ? "Retry · \(title)" : title
    }
}

struct ChatToolApprovalCardView: View {
    @Environment(NativeScreenContext.self) private var context
    @Environment(\.vesperTheme) private var theme

    let approval: API.Approval
    /// Set when the chat's current segment runs on the person's machine: the card shows amber.
    var hostExecution: API.ChatExecution? = nil
    @State private var busy = false
    @State private var errorMessage: String?
    @State private var lastAction: ChatApprovalAction?

    private var failed: ChatApprovalAction? { errorMessage == nil ? nil : lastAction }

    var body: some View {
        if let hostExecution, approval.state == .pending {
            hostCard(hostExecution)
        } else if let row = ChatExecutionDisplay.resolvedRow(for: approval) {
            resolvedRow(row)
        } else {
            standardCard
        }
    }

    private func resolvedRow(_ row: ChatExecutionDisplay.ResolvedRow) -> some View {
        let p = theme.palette
        return HStack(spacing: 8) {
            if let badge = row.badge { badgeCapsule(badge) }
            Text(row.lead)
                .font(.system(size: theme.pointSize(.small), weight: .medium))
                .foregroundStyle(p.text)
            Text(row.command)
                .font(.system(size: theme.pointSize(.mono), design: .monospaced))
                .foregroundStyle(p.secondaryText)
                .lineLimit(1)
                .truncationMode(.tail)
            Spacer(minLength: 8)
            Text(row.trailing)
                .font(.system(size: theme.pointSize(.micro)))
                .foregroundStyle(p.tertiaryText)
                .lineLimit(1)
        }
        .padding(.horizontal, 10)
        .padding(.vertical, 6)
        .background(theme.swiftUIColor("surface-sunken", fallback: p.surface), in: RoundedRectangle(cornerRadius: 8))
        .overlay(RoundedRectangle(cornerRadius: 8).stroke(p.border))
    }

    private func badgeCapsule(_ text: String) -> some View {
        Text(text)
            .font(.system(size: 9.5, weight: .bold))
            .tracking(0.4)
            .foregroundStyle(HostTone.text(theme))
            .padding(.horizontal, 6)
            .padding(.vertical, 2)
            .background(HostTone.fill(theme), in: Capsule())
            .overlay(Capsule().stroke(HostTone.stroke(theme), lineWidth: 1))
    }

    private func hostCard(_ exec: API.ChatExecution) -> some View {
        let p = theme.palette
        let card = ChatExecutionDisplay.approvalCard(for: approval)
        let command = ChatExecutionDisplay.shellCommand(of: approval)
        let shown = command ?? approval.actionSummary
        let title = card.kind == .ordinary
            ? ChatExecutionDisplay.liveApprovalTitle(persona: approval.agent.name, node: exec.hostNode)
            : card.title
        let explanation = Self.explanation(for: approval)
        return VStack(alignment: .leading, spacing: 10) {
            HStack(alignment: .top, spacing: 10) {
                ZStack {
                    Circle().fill(HostTone.fill(theme))
                    Circle().stroke(HostTone.stroke(theme))
                    Image(systemName: card.kind == .sudo ? "lock.fill" : "laptopcomputer")
                        .font(.system(size: 13))
                        .foregroundStyle(HostTone.text(theme))
                }
                .frame(width: 30, height: 30)
                VStack(alignment: .leading, spacing: 2) {
                    HStack(spacing: 6) {
                        Text(title)
                            .font(.system(size: theme.pointSize(.body), weight: .semibold))
                            .foregroundStyle(p.text)
                        if let badge = card.badge { badgeCapsule(badge) }
                    }
                    if let subtitle = card.subtitle {
                        Text(subtitle)
                            .font(.system(size: theme.pointSize(.small)))
                            .foregroundStyle(p.secondaryText)
                    } else if card.kind == .ordinary, !approval.riskSummary.isEmpty, explanation == nil {
                        Text(approval.riskSummary)
                            .font(.system(size: theme.pointSize(.small)))
                            .foregroundStyle(p.secondaryText)
                    }
                }
            }
            if card.kind == .sudo, let body = card.noteBody {
                Text(body)
                    .font(.system(size: theme.pointSize(.small)))
                    .foregroundStyle(p.secondaryText)
            }
            HStack(alignment: .top, spacing: 8) {
                Text(command.map { "$ \($0)" } ?? shown)
                    .font(.system(size: theme.pointSize(.mono), design: .monospaced))
                    .foregroundStyle(p.text)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .textSelection(.enabled)
                if card.kind == .sudo {
                    Button(card.copyTitle) { copyToPasteboard(shown) }
                        .buttonStyle(.vesper(.outline))
                        .controlSize(.small)
                }
            }
            .padding(8)
            .background(p.background, in: RoundedRectangle(cornerRadius: 6))
            .overlay(RoundedRectangle(cornerRadius: 6).stroke(HostTone.stroke(theme).opacity(0.6)))
            if let explanation {
                explanationSection(explanation)
            }
            if card.kind == .install, let noteTitle = card.noteTitle {
                VStack(alignment: .leading, spacing: 2) {
                    Text(noteTitle)
                        .font(.system(size: theme.pointSize(.small), weight: .semibold))
                    if let body = card.noteBody {
                        Text(body).font(.system(size: theme.pointSize(.small)))
                    }
                }
                .foregroundStyle(HostTone.text(theme))
                .frame(maxWidth: .infinity, alignment: .leading)
                .padding(8)
                .background(HostTone.fill(theme), in: RoundedRectangle(cornerRadius: 6))
                .overlay(RoundedRectangle(cornerRadius: 6).stroke(HostTone.stroke(theme)))
            }
            HStack(spacing: 8) {
                Button(ChatApprovalAction.deny.label(card.denyTitle, retrying: failed)) { decide(.deny) }
                    .buttonStyle(.vesper(.danger))
                    .disabled(busy)
                Spacer(minLength: 0)
                if let terminal = card.openTerminalTitle {
                    Button(terminal) { copyToPasteboard(shown); openTerminal() }
                        .buttonStyle(.vesper(.outline))
                        .disabled(busy)
                }
                if let allowAll = card.allowAllTitle {
                    Button(ChatApprovalAction.allInChat.label(allowAll, retrying: failed)) { decide(.approve, allowAllInChat: true) }
                        .buttonStyle(.vesper(.approveOutline))
                        .disabled(busy)
                }
                if let allow = card.allowInChatTitle {
                    Button(ChatApprovalAction.inChat.label(allow, retrying: failed)) { decide(.approve, allowInChat: true) }
                        .buttonStyle(.vesper(.outline))
                        .disabled(busy)
                }
                Button(ChatApprovalAction.once.label(card.allowOnceTitle, retrying: failed)) { decide(.approve) }
                    .buttonStyle(.vesper(.primary))
                    .disabled(busy)
            }
            ForEach([card.allowAllHint, card.allowInChatHint].compactMap { $0 }, id: \.self) { hint in
                Text(hint)
                    .font(.system(size: theme.pointSize(.micro)))
                    .foregroundStyle(p.tertiaryText)
            }
            if let footer = card.footer {
                Text(footer)
                    .font(.system(size: theme.pointSize(.micro)))
                    .foregroundStyle(p.tertiaryText)
            }
            Text("Waiting for your approval…")
                .font(.system(size: theme.pointSize(.micro)))
                .foregroundStyle(p.tertiaryText)
            if let errorMessage {
                Label(errorMessage, systemImage: "exclamationmark.triangle")
                    .font(.system(size: theme.pointSize(.small)))
                    .foregroundStyle(theme.swiftUIColor("pill-blocked-fg", fallback: .red))
            }
        }
        .padding(12)
        .background(HostTone.fill(theme).opacity(theme.mode == .dark ? 0.5 : 0.45), in: RoundedRectangle(cornerRadius: 10))
        .background(theme.swiftUIColor("surface-sunken", fallback: p.surface), in: RoundedRectangle(cornerRadius: 10))
        .overlay(RoundedRectangle(cornerRadius: 10).stroke(HostTone.stroke(theme)))
    }

    /// EXPLANATION: Vesper's own risk flags first (they never come from the model), then the
    /// fast model's summary (a skeleton while it writes), then the persona's own note.
    private func explanationSection(_ e: CcHostExplanation) -> some View {
        let p = theme.palette
        return VStack(alignment: .leading, spacing: 6) {
            HStack(spacing: 6) {
                Text(e.header)
                    .font(.system(size: 9.5, weight: .bold))
                    .tracking(0.6)
                    .foregroundStyle(p.tertiaryText)
                Spacer(minLength: 8)
                if let source = e.source {
                    Text(source)
                        .font(.system(size: theme.pointSize(.micro)))
                        .foregroundStyle(p.tertiaryText)
                        .lineLimit(1)
                }
            }
            if !e.flags.isEmpty {
                HStack(spacing: 6) {
                    ForEach(e.flags, id: \.label) { flag in riskChip(flag) }
                }
            }
            if let body = e.body {
                Text(body)
                    .font(.system(size: theme.pointSize(.small)))
                    .foregroundStyle(p.text)
                    .fixedSize(horizontal: false, vertical: true)
                    .textSelection(.enabled)
            } else if e.loading {
                VStack(alignment: .leading, spacing: 5) {
                    skeletonLine.frame(maxWidth: .infinity)
                    skeletonLine.frame(width: 180)
                }
                .accessibilityLabel("Writing an explanation")
            } else if let missing = e.missing {
                Text(missing)
                    .font(.system(size: theme.pointSize(.small)))
                    .foregroundStyle(p.tertiaryText)
            }
            if let note = e.agentNote {
                Text(note)
                    .font(.system(size: theme.pointSize(.micro)))
                    .foregroundStyle(p.tertiaryText)
                    .fixedSize(horizontal: false, vertical: true)
            }
        }
        .padding(8)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(p.background.opacity(0.6), in: RoundedRectangle(cornerRadius: 6))
        .overlay(RoundedRectangle(cornerRadius: 6).stroke(p.border.opacity(0.7)))
    }

    /// The card's EXPLANATION section (risk flags, model summary, persona note); nil when empty.
    static func explanation(for a: API.Approval) -> CcHostExplanation? {
        ccHostApprovalExplanation(state: a.explanationState?.rawValue, explanation: a.explanation, model: a.explanationModel,
                                  persona: a.agent.name, agentNote: a.agentNote, riskFlags: (a.riskFlags ?? []).map(\.rawValue))
    }

    private var skeletonLine: some View {
        RoundedRectangle(cornerRadius: 3)
            .fill(theme.palette.border.opacity(0.7))
            .frame(height: 9)
    }

    private func riskChip(_ flag: CcRiskFlag) -> some View {
        let color: Color = switch flag.tone {
        case .calm: theme.swiftUIColor("state-done", fallback: .green)
        case .caution: HostTone.text(theme)
        case .danger: theme.swiftUIColor("pill-blocked-fg", fallback: .red)
        }
        return Text(flag.label)
            .font(.system(size: theme.pointSize(.micro), weight: .semibold))
            .foregroundStyle(color)
            .padding(.horizontal, 7)
            .padding(.vertical, 2)
            .background(color.opacity(0.1), in: Capsule())
            .overlay(Capsule().stroke(color.opacity(0.45), lineWidth: 1))
    }

    private func copyToPasteboard(_ text: String) {
        NSPasteboard.general.clearContents()
        NSPasteboard.general.setString(text, forType: .string)
    }

    /// Opens Terminal.app; the person pastes the command and then decides on the card.
    private func openTerminal() {
        NSWorkspace.shared.openApplication(
            at: URL(fileURLWithPath: "/System/Applications/Utilities/Terminal.app"),
            configuration: NSWorkspace.OpenConfiguration())
    }

    private var standardCard: some View {
        let p = theme.palette
        let badge = ChatCardDisplay.stateBadge(for: approval.state.rawValue)

        return VStack(alignment: .leading, spacing: 8) {
            HStack(spacing: 8) {
                Image(systemName: "shield")
                    .foregroundStyle(theme.swiftUIColor("state-human", fallback: .orange))
                Text(approval.actionSummary)
                    .font(.system(size: theme.pointSize(.body), weight: .semibold))
                    .foregroundStyle(p.text)
                Spacer(minLength: 8)
                TonePill(label: badge.label, tone: badge.tone.pillTone)
            }

            if !approval.riskSummary.isEmpty {
                Text(approval.riskSummary)
                    .font(.system(size: theme.pointSize(.small)))
                    .foregroundStyle(p.secondaryText)
            }

            if let preview = approval.actionPreview, !preview.isEmpty {
                Text(preview)
                    .font(.system(size: theme.pointSize(.mono), design: .monospaced))
                    .foregroundStyle(p.text)
                    .padding(8)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .background(p.background, in: RoundedRectangle(cornerRadius: 6))
                    .textSelection(.enabled)
            }

            if approval.state == .pending {
                HStack(spacing: 8) {
                    Button(ChatApprovalAction.deny.label("Deny", retrying: failed)) { decide(.deny) }
                        .buttonStyle(.vesper(.danger))
                        .disabled(busy)
                    Spacer(minLength: 0)
                    Button(ChatApprovalAction.once.label("Approve once", retrying: failed)) { decide(.approve) }
                        .buttonStyle(.vesper(.primary))
                        .disabled(busy)
                }
            }

            if let errorMessage {
                Label(errorMessage, systemImage: "exclamationmark.triangle")
                    .font(.system(size: theme.pointSize(.small)))
                    .foregroundStyle(theme.swiftUIColor("pill-blocked-fg", fallback: .red))
            }
        }
        .modifier(ChatApprovalPanel(pending: approval.state == .pending))
    }

    private func decide(_ decision: API.DecideApprovalDecision, allowInChat: Bool = false, allowAllInChat: Bool = false) {
        guard !busy else { return }
        busy = true
        errorMessage = nil
        lastAction = decision == .deny ? .deny : (allowAllInChat ? .allInChat : (allowInChat ? .inChat : .once))
        let body: API.DecideApprovalBody? = allowAllInChat
            ? API.DecideApprovalBody(allowAllInChat: true)
            : allowInChat ? API.DecideApprovalBody(allowInChat: true) : nil
        Task {
            do {
                _ = try await context.store.mutate(
                    API.decideApproval(id: approval.id, decision: decision, body: body),
                    invalidating: QueryInvalidation(resources: ["chats", "approvals", "inbox"])
                )
            } catch {
                errorMessage = (error as? APIError)?.userMessage ?? error.localizedDescription
            }
            busy = false
        }
    }
}

// MARK: - Connector MCP Tool Approval Card

struct ChatConnectorApprovalCardView: View {
    @Environment(NativeScreenContext.self) private var context
    @Environment(\.vesperTheme) private var theme

    let approval: API.ConnectorApproval
    @State private var busy = false
    @State private var errorMessage: String?
    @State private var lastAction: ChatApprovalAction?

    private var failed: ChatApprovalAction? { errorMessage == nil ? nil : lastAction }

    var body: some View {
        let p = theme.palette
        let who = approval.persona?.name ?? "Assistant"
        let formattedArgs = ChatCardDisplay.formattedJSONObject(approval.arguments)

        VStack(alignment: .leading, spacing: 8) {
            HStack(spacing: 8) {
                if let persona = approval.persona {
                    WorkPersonaAvatarView(id: persona.id, handle: nil, name: persona.name, size: 18)
                } else {
                    Image(systemName: "puzzlepiece.extension.fill")
                        .foregroundStyle(theme.swiftUIColor("state-human", fallback: .orange))
                }
                Text("\(who) wants to use \(approval.connectorName)")
                    .font(.system(size: theme.pointSize(.body), weight: .semibold))
                    .foregroundStyle(p.text)
                if approval.connectorKind == .desktopStdio {
                    let host = (approval.hostName?.isEmpty == false) ? approval.hostName! : nil
                    let badgeText = host.map { "Desktop \u{00B7} \($0)" } ?? "Desktop"
                    Text(badgeText)
                        .font(.system(size: theme.pointSize(.micro), weight: .medium))
                        .foregroundStyle(p.accent)
                        .padding(.horizontal, 6)
                        .padding(.vertical, 2)
                        .background(p.accent.opacity(0.12), in: Capsule())
                } else if approval.connectorKind == .serverStdio {
                    Text("Server")
                        .font(.system(size: theme.pointSize(.micro), weight: .medium))
                        .foregroundStyle(p.secondaryText)
                        .padding(.horizontal, 6)
                        .padding(.vertical, 2)
                        .background(p.surface, in: Capsule())
                        .overlay(Capsule().stroke(p.border))
                }
                Spacer(minLength: 8)
                TonePill(label: "Pending", tone: "human")
            }

            VStack(alignment: .leading, spacing: 4) {
                Text(approval.tool)
                    .font(.system(size: theme.pointSize(.mono), design: .monospaced))
                    .foregroundStyle(p.text)
                    .textSelection(.enabled)
                if let formattedArgs {
                    ScrollView {
                        Text(formattedArgs)
                            .font(.system(size: theme.pointSize(.mono), design: .monospaced))
                            .foregroundStyle(p.secondaryText)
                            .frame(maxWidth: .infinity, alignment: .leading)
                            .textSelection(.enabled)
                    }
                    .frame(maxHeight: 160)
                }
            }
            .padding(8)
            .frame(maxWidth: .infinity, alignment: .leading)
            .background(p.background, in: RoundedRectangle(cornerRadius: 6))
            .overlay(RoundedRectangle(cornerRadius: 6).stroke(p.border.opacity(0.6)))

            HStack(spacing: 8) {
                Button(ChatApprovalAction.once.label("Allow once", retrying: failed)) { decide(.allow) }
                    .buttonStyle(.vesper(.approve))
                    .disabled(busy)
                Button(ChatApprovalAction.always.label("Always allow", retrying: failed)) { decide(.always) }
                    .buttonStyle(.vesper(.approveOutline))
                    .disabled(busy)
                Button(ChatApprovalAction.deny.label("Deny", retrying: failed)) { decide(.deny) }
                    .buttonStyle(.vesper(.danger))
                    .disabled(busy)
            }

            if let errorMessage {
                Label(errorMessage, systemImage: "exclamationmark.triangle")
                    .font(.system(size: theme.pointSize(.small)))
                    .foregroundStyle(theme.swiftUIColor("pill-blocked-fg", fallback: .red))
            }
        }
        .modifier(ChatApprovalPanel())
    }

    private func decide(_ decision: API.ConnectorApprovalDecision.Decision) {
        guard !busy else { return }
        busy = true
        errorMessage = nil
        lastAction = decision == .deny ? .deny : (decision == .always ? .always : .once)
        Task {
            defer { busy = false }
            if decision != .deny {
                if approval.connectorKind == .desktopStdio {
                    if TouchID.canPrompt() {
                        guard await TouchID.authenticate(
                            reason: "approve \(approval.connectorName) desktop tool \(approval.tool)",
                            passwordFallback: true
                        ) else {
                            errorMessage = "Touch ID wasn\u{2019}t confirmed."
                            return
                        }
                    } else if let system = context.window()?.app.system {
                        guard await system.confirmApproval(scope: .connectorApprovals) else {
                            errorMessage = "Touch ID wasn\u{2019}t confirmed."
                            return
                        }
                    }
                } else if let system = context.window()?.app.system {
                    guard await system.confirmApproval(scope: .connectorApprovals) else {
                        errorMessage = "Touch ID wasn\u{2019}t confirmed."
                        return
                    }
                }
            }
            do {
                _ = try await context.store.mutate(
                    API.decideConnectorApproval(id: approval.id, body: API.ConnectorApprovalDecision(decision: decision)),
                    invalidating: QueryInvalidation(resources: ["chats", "connectors", "inbox", "bootstrap"])
                )
            } catch {
                errorMessage = (error as? APIError)?.userMessage ?? error.localizedDescription
            }
        }
    }
}

// MARK: - API Secret Approval Card

struct ChatSecretApprovalCardView: View {
    @Environment(NativeScreenContext.self) private var context
    @Environment(\.vesperTheme) private var theme

    let approval: API.ApiSecretApproval
    @State private var busy = false
    @State private var errorMessage: String?
    @State private var lastAction: ChatApprovalAction?

    private var failed: ChatApprovalAction? { errorMessage == nil ? nil : lastAction }

    var body: some View {
        let p = theme.palette
        let who = approval.persona?.name ?? "Assistant"
        let canAlways = ChatCardDisplay.canAlwaysAllowSecretApproval(method: approval.method)
        let sortedHeaders = approval.headers.keys.sorted()

        VStack(alignment: .leading, spacing: 8) {
            HStack(spacing: 8) {
                if let persona = approval.persona {
                    WorkPersonaAvatarView(id: persona.id, handle: nil, name: persona.name, size: 18)
                } else {
                    Image(systemName: "key.fill")
                        .foregroundStyle(theme.swiftUIColor("state-human", fallback: .orange))
                }
                Text("\(who) wants to use \(approval.secretName)")
                    .font(.system(size: theme.pointSize(.body), weight: .semibold))
                    .foregroundStyle(p.text)
                Spacer(minLength: 8)
                TonePill(label: "Pending", tone: "human")
            }

            VStack(alignment: .leading, spacing: 4) {
                Text("\(approval.method) \(approval.url)")
                    .font(.system(size: theme.pointSize(.mono), design: .monospaced))
                    .foregroundStyle(p.text)
                    .textSelection(.enabled)
                Text(ChatCardDisplay.secretSentAs(placement: approval.placement.rawValue, key: approval.placementKey, handle: approval.secretHandle))
                    .font(.system(size: theme.pointSize(.micro), design: .monospaced))
                    .foregroundStyle(p.tertiaryText)
                if !sortedHeaders.isEmpty {
                    Text(sortedHeaders.map { "\($0): \(approval.headers[$0] ?? "")" }.joined(separator: "\n"))
                        .font(.system(size: theme.pointSize(.micro), design: .monospaced))
                        .foregroundStyle(p.secondaryText)
                        .textSelection(.enabled)
                }
                if !approval.body.isEmpty {
                    ScrollView {
                        Text(approval.body)
                            .font(.system(size: theme.pointSize(.mono), design: .monospaced))
                            .foregroundStyle(p.secondaryText)
                            .frame(maxWidth: .infinity, alignment: .leading)
                            .textSelection(.enabled)
                    }
                    .frame(maxHeight: 140)
                }
            }
            .padding(8)
            .frame(maxWidth: .infinity, alignment: .leading)
            .background(p.background, in: RoundedRectangle(cornerRadius: 6))
            .overlay(RoundedRectangle(cornerRadius: 6).stroke(p.border.opacity(0.6)))

            HStack(spacing: 8) {
                Button(ChatApprovalAction.once.label("Allow once", retrying: failed)) { decide(.allow) }
                    .buttonStyle(.vesper(.approve))
                    .disabled(busy)
                if canAlways {
                    Button(ChatApprovalAction.always.label("Always allow reads", retrying: failed)) { decide(.always) }
                        .buttonStyle(.vesper(.approveOutline))
                        .disabled(busy)
                }
                Button(ChatApprovalAction.deny.label("Deny", retrying: failed)) { decide(.deny) }
                    .buttonStyle(.vesper(.danger))
                    .disabled(busy)
            }

            if let errorMessage {
                Label(errorMessage, systemImage: "exclamationmark.triangle")
                    .font(.system(size: theme.pointSize(.small)))
                    .foregroundStyle(theme.swiftUIColor("pill-blocked-fg", fallback: .red))
            }
        }
        .modifier(ChatApprovalPanel())
    }

    private func decide(_ decision: API.ConnectorApprovalDecision.Decision) {
        guard !busy else { return }
        busy = true
        errorMessage = nil
        lastAction = decision == .deny ? .deny : (decision == .always ? .always : .once)
        Task {
            defer { busy = false }
            if decision != .deny, let system = context.window()?.app.system {
                guard await system.confirmApproval(scope: .secretApprovals) else {
                    errorMessage = "Touch ID wasn\u{2019}t confirmed."
                    return
                }
            }
            do {
                _ = try await context.store.mutate(
                    API.decideApiSecretApproval(id: approval.id, body: API.ConnectorApprovalDecision(decision: decision)),
                    invalidating: QueryInvalidation(resources: ["chats", "api-secrets", "inbox", "bootstrap"])
                )
            } catch {
                errorMessage = (error as? APIError)?.userMessage ?? error.localizedDescription
            }
        }
    }
}

// MARK: - Connector Proposal Card

struct ChatConnectorProposalCardView: View {
    @Environment(NativeScreenContext.self) private var context
    @Environment(\.vesperTheme) private var theme

    let proposal: API.ConnectorProposal
    @State private var token = ""
    @State private var showCodeViewer = false
    @State private var busy = false
    @State private var errorMessage: String?

    private var isManaged: Bool {
        ConnectorDisplay.isManagedStdio(proposal.kind)
            || proposal.sourceType == .scriptedBundle
            || !(proposal.bundleFiles ?? [:]).isEmpty
    }

    private var isUpdate: Bool {
        proposal.proposalKind == .update
    }

    private var headerTitle: String {
        let who = proposal.proposedBy?.name ?? "Assistant"
        if isUpdate {
            return "\(who) wants to update \(proposal.name)"
        }
        if isManaged {
            return "\(who) wants to deploy \(proposal.name)"
        }
        return "\(who) wants to add a connector: \(proposal.name)"
    }

    private var primaryButtonTitle: String {
        if isUpdate { return "Approve Update" }
        if isManaged { return "Approve & Deploy" }
        return proposal.authKind == .oauth ? "Connect & sign in" : "Connect"
    }

    var body: some View {
        let p = theme.palette
        let needsToken = !isManaged && proposal.authKind == .token
        let badgeLabel = ConnectorDisplay.proposalBadgeLabel(kind: proposal.kind, sourceType: proposal.sourceType)
        let launchSummary = ConnectorDisplay.launchSpecSummaryLine(sourceType: proposal.sourceType, spec: proposal.launchSpec)
        let capabilities = proposal.requestedCapabilities ?? []
        let sha = (proposal.bundleSha256 ?? "").trimmingCharacters(in: .whitespacesAndNewlines)
        let diff = (proposal.diffSummary ?? "").trimmingCharacters(in: .whitespacesAndNewlines)
        let files = proposal.bundleFiles ?? [:]
        let hasInspectableCode = !diff.isEmpty || !files.isEmpty

        VStack(alignment: .leading, spacing: 8) {
            HStack(spacing: 8) {
                if let persona = proposal.proposedBy {
                    WorkPersonaAvatarView(id: persona.id, handle: nil, name: persona.name, size: 18)
                } else {
                    Image(systemName: isManaged ? "terminal.fill" : "puzzlepiece.extension.fill")
                        .foregroundStyle(theme.swiftUIColor("state-human", fallback: .orange))
                }
                Text(headerTitle)
                    .font(.system(size: theme.pointSize(.body), weight: .semibold))
                    .foregroundStyle(p.text)
                Text(badgeLabel)
                    .font(.system(size: theme.pointSize(.micro), weight: .medium))
                    .foregroundStyle(proposal.kind == .desktopStdio ? p.accent : p.secondaryText)
                    .padding(.horizontal, 6)
                    .padding(.vertical, 2)
                    .background(
                        proposal.kind == .desktopStdio ? p.accent.opacity(0.12) : p.surface,
                        in: Capsule()
                    )
                    .overlay(
                        Capsule().stroke(proposal.kind == .desktopStdio ? p.accent.opacity(0.35) : p.border)
                    )
                Spacer(minLength: 8)
                TonePill(label: isUpdate ? "Update" : "Pending", tone: "human")
            }

            if isManaged {
                if let launchSummary, !launchSummary.isEmpty {
                    Text(launchSummary)
                        .font(.system(size: theme.pointSize(.small), design: .monospaced))
                        .foregroundStyle(p.text)
                        .padding(8)
                        .frame(maxWidth: .infinity, alignment: .leading)
                        .background(p.background, in: RoundedRectangle(cornerRadius: 6))
                        .overlay(RoundedRectangle(cornerRadius: 6).stroke(p.border.opacity(0.6)))
                        .textSelection(.enabled)
                }
            } else if !proposal.url.isEmpty {
                Text(proposal.url)
                    .font(.system(size: theme.pointSize(.small), design: .monospaced))
                    .foregroundStyle(p.secondaryText)
                    .textSelection(.enabled)
            }

            if !proposal.reason.isEmpty {
                Text(proposal.reason)
                    .font(.system(size: theme.pointSize(.small)))
                    .foregroundStyle(p.secondaryText)
            }

            if !capabilities.isEmpty {
                VStack(alignment: .leading, spacing: 4) {
                    Text("Requested permissions")
                        .font(.system(size: theme.pointSize(.micro), weight: .semibold))
                        .foregroundStyle(p.tertiaryText)
                    HStack(spacing: 6) {
                        ForEach(capabilities, id: \.self) { cap in
                            Text(cap)
                                .font(.system(size: theme.pointSize(.micro), weight: .medium))
                                .foregroundStyle(p.text)
                                .padding(.horizontal, 7)
                                .padding(.vertical, 2)
                                .background(p.surface, in: Capsule())
                                .overlay(Capsule().stroke(p.border))
                        }
                    }
                }
            }

            if !sha.isEmpty {
                HStack(spacing: 6) {
                    Image(systemName: "checkmark.seal")
                        .font(.system(size: 11))
                        .foregroundStyle(p.tertiaryText)
                    Text("sha256: \(String(sha.prefix(16)))\u{2026}")
                        .font(.system(size: theme.pointSize(.micro), design: .monospaced))
                        .foregroundStyle(p.secondaryText)
                        .textSelection(.enabled)
                }
            }

            if hasInspectableCode {
                DisclosureGroup(
                    isExpanded: $showCodeViewer,
                    content: {
                        ScrollView {
                            VStack(alignment: .leading, spacing: 10) {
                                if !diff.isEmpty {
                                    VStack(alignment: .leading, spacing: 4) {
                                        Text("Diff Summary")
                                            .font(.system(size: theme.pointSize(.micro), weight: .semibold))
                                            .foregroundStyle(p.tertiaryText)
                                        Text(diff)
                                            .font(.system(size: theme.pointSize(.mono), design: .monospaced))
                                            .foregroundStyle(p.text)
                                            .frame(maxWidth: .infinity, alignment: .leading)
                                            .textSelection(.enabled)
                                    }
                                }
                                ForEach(files.keys.sorted(), id: \.self) { path in
                                    VStack(alignment: .leading, spacing: 4) {
                                        Text(path)
                                            .font(.system(size: theme.pointSize(.micro), weight: .semibold, design: .monospaced))
                                            .foregroundStyle(p.accent)
                                        Text(files[path] ?? "")
                                            .font(.system(size: theme.pointSize(.mono), design: .monospaced))
                                            .foregroundStyle(p.secondaryText)
                                            .frame(maxWidth: .infinity, alignment: .leading)
                                            .textSelection(.enabled)
                                    }
                                }
                            }
                            .padding(8)
                        }
                        .frame(maxHeight: 220)
                        .background(p.background, in: RoundedRectangle(cornerRadius: 6))
                        .overlay(RoundedRectangle(cornerRadius: 6).stroke(p.border.opacity(0.6)))
                    },
                    label: {
                        Text(
                            !diff.isEmpty
                                ? "Inspect Diff & Source Files (\(files.count))"
                                : "Inspect Source Files (\(files.count))"
                        )
                        .font(.system(size: theme.pointSize(.small), weight: .medium))
                        .foregroundStyle(p.accent)
                    }
                )
            }

            HStack(spacing: 8) {
                if needsToken {
                    SecureField("Paste bearer token\u{2026}", text: $token)
                        .textFieldStyle(.roundedBorder)
                        .disabled(busy)
                }
                Button(primaryButtonTitle) { approve() }
                    .buttonStyle(.vesper(.approve))
                    .disabled(busy || (needsToken && token.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty))
                Button("Decline") { decline() }
                    .buttonStyle(.vesper(.danger))
                    .disabled(busy)
            }

            if let errorMessage {
                Text(errorMessage)
                    .font(.system(size: theme.pointSize(.small)))
                    .foregroundStyle(theme.swiftUIColor("pill-blocked-fg", fallback: .red))
            }
        }
        .padding(12)
        .background(theme.swiftUIColor("surface-sunken", fallback: p.surface), in: RoundedRectangle(cornerRadius: 10))
        .overlay(RoundedRectangle(cornerRadius: 10).stroke(p.border))
    }

    private func approve() {
        guard !busy else { return }
        let trimmedToken = token.trimmingCharacters(in: .whitespacesAndNewlines)
        if !isManaged && proposal.authKind == .token && trimmedToken.isEmpty { return }
        busy = true
        errorMessage = nil
        Task {
            defer { busy = false }
            if proposal.kind == .desktopStdio {
                if TouchID.canPrompt() {
                    let actionWord = isUpdate ? "update" : "deploy"
                    guard await TouchID.authenticate(
                        reason: "\(actionWord) desktop plugin \(proposal.name)",
                        passwordFallback: true
                    ) else {
                        errorMessage = "Touch ID wasn\u{2019}t confirmed."
                        return
                    }
                } else if let system = context.window()?.app.system {
                    guard await system.confirmApproval(scope: .connectorApprovals) else {
                        errorMessage = "Touch ID wasn\u{2019}t confirmed."
                        return
                    }
                }
            }
            do {
                let reqBody = API.ApproveConnectorProposalRequest(
                    expectedSha256: proposal.bundleSha256,
                    spaceIds: proposal.spaceIds,
                    token: (!isManaged && proposal.authKind == .token) ? trimmedToken : nil
                )
                let created = try await context.store.mutate(
                    API.approveConnectorProposal(id: proposal.id, body: reqBody),
                    invalidating: QueryInvalidation(resources: ["chats", "connectors", "inbox", "bootstrap"])
                )
                token = ""
                if let authUrl = created.authorizeUrl, !authUrl.isEmpty {
                    context.openExternal(authUrl)
                }
            } catch {
                errorMessage = (error as? APIError)?.userMessage ?? error.localizedDescription
            }
        }
    }

    private func decline() {
        guard !busy else { return }
        busy = true
        errorMessage = nil
        Task {
            defer { busy = false }
            do {
                _ = try await context.store.mutate(
                    API.declineConnectorProposal(id: proposal.id),
                    invalidating: QueryInvalidation(resources: ["chats"])
                )
            } catch {
                errorMessage = (error as? APIError)?.userMessage ?? error.localizedDescription
            }
        }
    }
}

// MARK: - Push Request Card

/// Push request cards placed in the transcript (`ChatPushPlacement`), indented under the reply
/// that asked for them.
struct ChatPushRequestStackView: View {
    @Environment(\.vesperTheme) private var theme

    let requests: [API.PushRequest]
    var avatarSize: AppearanceChatAvatarSize? = nil
    /// Active turn's run context, used only while a push request is `staging` before
    /// `report.selfCheck` is persisted so Stage 1 carries over seamlessly from `run_pr_gates`.
    var liveRunId: String? = nil
    var liveSince: String? = nil

    var body: some View {
        let resolvedAvatarSize = avatarSize ?? theme.chatAvatarSize
        VStack(alignment: .leading, spacing: 10) {
            ForEach(requests, id: \.id) { request in
                ChatPushRequestCardView(
                    request: request,
                    liveRunId: liveRunId,
                    liveSince: liveSince
                )
            }
        }
        .frame(maxWidth: 720, alignment: .leading)
        .padding(.leading, resolvedAvatarSize.bodyLeadingInset)
    }
}

struct ChatPushRequestCardView: View {
    @Environment(NativeScreenContext.self) private var context
    @Environment(\.vesperTheme) private var theme

    let request: API.PushRequest
    var liveRunId: String? = nil
    var liveSince: String? = nil
    @State private var busy = false
    @State private var errorMessage: String?

    /// Reads the turn's live `run_pr_gates` self-check only during the brief window
    /// after `request_push` creates a staging push request and before `Runner.stage`
    /// attaches `self_check` to `request.gateReport`.
    private var liveSelfCheckBridge: ChatPRGateLiveState? {
        guard request.state == .staging,
              request.gateReport?.selfCheck == nil,
              let liveRunId, !liveRunId.isEmpty else {
            return nil
        }
        let liveEvents = context.store.entry(ChatTurnActivity.liveEventsRequest(runId: liveRunId, since: liveSince)).data?.events ?? []
        let persistedRaw = liveEvents.isEmpty
            ? (context.store.entry(API.listRunEvents(id: liveRunId)).data?.events ?? [])
            : liveEvents
        let persisted = persistedRaw.map(ChatRunEvent.init)
        let merged = context.chatStreams.mergedEvents(persisted: persisted, runId: liveRunId)
        return ChatTurnActivity.fold(events: merged, since: liveSince, now: Date()).prGateLive
    }

    private var activeChatId: String? {
        if let cid = context.match.params["id"], !cid.isEmpty, context.match.screen == .chatDetail {
            return cid
        }
        return nil
    }

    var body: some View {
        let p = theme.palette
        let badge = ChatCardDisplay.stateBadge(for: request.state.rawValue)
        let isInconclusiveEnv = PRGateConfigDisplay.isInconclusiveEnvironmentReport(request.gateReport)
        let gatesFailed = request.gateReport?.status == .failed && request.gateReport?.requireOverride == true
        let blocksAlways = request.gateReport?.status == .failed || request.gateReport?.configModified == true || isInconclusiveEnv
        let canFixGates = PRGateConfigDisplay.canRemediateGates(request.gateReport)
        let headerAccent: Color = {
            if request.state == .pushed {
                return theme.swiftUIColor("state-done", fallback: .green)
            }
            if request.state == .pending && isInconclusiveEnv {
                return theme.swiftUIColor("state-human", fallback: .orange)
            }
            if request.state == .failed || (request.state == .pending && gatesFailed) {
                return theme.swiftUIColor("pill-blocked-fg", fallback: .red)
            }
            return p.accent
        }()
        let headerGlyph: String = {
            if request.state == .pushed { return "checkmark" }
            if request.state == .pending && isInconclusiveEnv { return "exclamationmark.triangle.fill" }
            return "arrow.up.circle.fill"
        }()

        VStack(alignment: .leading, spacing: 8) {
            HStack(spacing: 8) {
                ZStack {
                    RoundedRectangle(cornerRadius: 6)
                        .fill(headerAccent.opacity(0.16))
                        .frame(width: 24, height: 24)
                    Image(systemName: headerGlyph)
                        .font(.system(size: 12, weight: .bold))
                        .foregroundStyle(headerAccent)
                }

                VStack(alignment: .leading, spacing: 2) {
                    Text(request.title.isEmpty ? "Push request" : request.title)
                        .font(.system(size: theme.pointSize(.body), weight: .semibold))
                        .foregroundStyle(p.text)
                        .lineLimit(1)
                    Text(pushSubtitleText(isInconclusiveEnv: isInconclusiveEnv))
                        .font(.system(size: theme.pointSize(.small), design: .monospaced))
                        .foregroundStyle(p.secondaryText)
                        .lineLimit(1)
                        .truncationMode(.middle)
                }

                Spacer(minLength: 8)

                if request.state != .pending, let prUrl = request.prUrl, !prUrl.isEmpty {
                    Button {
                        context.openExternal(prUrl)
                    } label: {
                        Label(
                            request.prNumber.map { "PR #\($0)" } ?? "Open PR",
                            systemImage: "arrow.up.right.square"
                        )
                    }
                    .buttonStyle(.vesper())
                }

                if request.state == .pending && isInconclusiveEnv {
                    TonePill(label: "Env Inconclusive", tone: "human")
                } else {
                    TonePill(label: badge.label, tone: badge.tone.pillTone)
                }
            }

            if !request.repository.isEmpty && request.state != .pushed {
                Text(request.repository)
                    .font(.system(size: theme.pointSize(.micro)))
                    .foregroundStyle(p.tertiaryText)
            }

            if let report = request.gateReport {
                ChatPRGatesReceiptView(
                    report: report,
                    live: request.state == .staging,
                    pushState: request.state,
                    liveSelfCheck: liveSelfCheckBridge,
                    onInspectLogs: { context.showLogs() },
                    onOpenDraftPR: { context.openExternal($0) }
                )
            }

            if let err = request.error, !err.isEmpty {
                Text(err)
                    .font(.system(size: theme.pointSize(.small)))
                    .foregroundStyle(theme.swiftUIColor("pill-blocked-fg", fallback: .red))
            }

            if request.state == .pending {
                HStack(spacing: 8) {
                    if isInconclusiveEnv {
                        if let chatId = activeChatId {
                            Button(busy ? "Sending…" : "Retry gates") {
                                retryGates(in: chatId)
                            }
                            .buttonStyle(.vesper(.primary))
                            .disabled(busy)
                        }
                        Button("Proceed (CI verifies)") {
                            decide(.push, overrideGates: gatesFailed ? true : nil)
                        }
                        .buttonStyle(.vesper(.approveOutline))
                        .disabled(busy)
                    } else {
                        if canFixGates {
                            Button(busy ? "Sending…" : "Fix failed gates") { remediateGates() }
                                .buttonStyle(.vesper(.primary))
                                .disabled(busy)
                        }
                        if gatesFailed {
                            Button("Override gates & push") { decide(.push, overrideGates: true) }
                                .buttonStyle(.vesper(.danger))
                                .disabled(busy)
                        } else {
                            Button("Push & open PR") { decide(.push) }
                                .buttonStyle(.vesper(.approve))
                                .disabled(busy)
                        }
                        if !blocksAlways {
                            Button("Always allow repo") { decide(.always) }
                                .buttonStyle(.vesper(.approveOutline))
                                .disabled(busy)
                        }
                    }

                    Button("Decline") { decide(.deny) }
                        .buttonStyle(.vesper(.danger))
                        .disabled(busy)

                    if let prUrl = request.prUrl, !prUrl.isEmpty {
                        Button {
                            context.openExternal(prUrl)
                        } label: {
                            Label(
                                request.prNumber.map { "PR #\($0)" } ?? "Open pull request",
                                systemImage: "arrow.up.right.square"
                            )
                        }
                        .buttonStyle(.vesper())
                    }
                }
            }

            if let errorMessage {
                Text(errorMessage)
                    .font(.system(size: theme.pointSize(.small)))
                    .foregroundStyle(theme.swiftUIColor("pill-blocked-fg", fallback: .red))
            }
        }
        .padding(12)
        .background(theme.swiftUIColor("surface-sunken", fallback: p.surface), in: RoundedRectangle(cornerRadius: 10))
        .overlay(
            RoundedRectangle(cornerRadius: 10)
                .stroke(
                    request.state == .pending && isInconclusiveEnv
                        ? headerAccent.opacity(0.50)
                        : p.border,
                    lineWidth: 1
                )
        )
    }

    private func pushSubtitleText(isInconclusiveEnv: Bool) -> String {
        let baseSummary = ChatCardDisplay.pushSummary(
            branch: request.branch,
            commitCount: request.commits.count,
            fileCount: request.files.count
        )
        if request.state == .pending && isInconclusiveEnv {
            let errN = max(1, request.gateReport?.errorCount ?? 1)
            return "\(request.branch) · 0 code failures · \(errN) env error\(errN == 1 ? "" : "s")"
        }
        if let sha = ccChatPrGateShortSha(sha: request.headSha), !request.branch.isEmpty {
            return baseSummary.replacingOccurrences(of: request.branch, with: "\(request.branch) @ \(sha)")
        }
        return baseSummary
    }

    private func retryGates(in chatId: String) {
        guard !busy else { return }
        busy = true
        errorMessage = nil
        let prompt = "Re-run PR quality gates on `\(request.branch)` and stage the push request again."
        Task {
            do {
                _ = try await context.store.mutate(
                    API.postChatMessage(id: chatId, body: API.NewChatMessage(body: prompt)),
                    invalidating: QueryInvalidation(resources: ["chats", "inbox", "push-requests"])
                )
            } catch {
                errorMessage = (error as? APIError)?.userMessage ?? error.localizedDescription
            }
            busy = false
        }
    }

    private func decide(_ decision: API.PushRequestDecision.Decision, overrideGates: Bool? = nil) {
        guard !busy else { return }
        busy = true
        errorMessage = nil
        Task {
            do {
                _ = try await context.store.mutate(
                    API.decidePushRequest(
                        id: request.id,
                        body: API.PushRequestDecision(decision: decision, overrideGates: overrideGates)
                    ),
                    invalidating: QueryInvalidation(resources: ["chats", "inbox", "push-requests"])
                )
            } catch {
                errorMessage = (error as? APIError)?.userMessage ?? error.localizedDescription
            }
            busy = false
        }
    }

    private func remediateGates() {
        guard !busy else { return }
        busy = true
        errorMessage = nil
        Task {
            do {
                _ = try await context.store.mutate(
                    API.remediatePushRequestGates(id: request.id),
                    invalidating: QueryInvalidation(resources: ["chats", "inbox", "push-requests"])
                )
            } catch {
                errorMessage = (error as? APIError)?.userMessage ?? error.localizedDescription
            }
            busy = false
        }
    }
}

// MARK: - API Secret Proposal Card

struct ChatSecretProposalCardView: View {
    @Environment(NativeScreenContext.self) private var context
    @Environment(\.vesperTheme) private var theme

    let proposal: API.ApiSecretProposal
    @State private var secretValue = ""
    @State private var busy = false
    @State private var errorMessage: String?

    var body: some View {
        let p = theme.palette
        VStack(alignment: .leading, spacing: 8) {
            HStack(spacing: 8) {
                Image(systemName: "key.fill")
                    .foregroundStyle(theme.swiftUIColor("state-human", fallback: .orange))
                Text("Secret proposal: \(proposal.name)")
                    .font(.system(size: theme.pointSize(.body), weight: .semibold))
                Spacer(minLength: 8)
                TonePill(label: "Pending", tone: "human")
            }

            Text("\(proposal.host) · \(ChatCardDisplay.secretPlacementLabel(placement: proposal.placement.rawValue, key: proposal.placementKey))")
                .font(.system(size: theme.pointSize(.small), design: .monospaced))
                .foregroundStyle(p.secondaryText)

            if !proposal.reason.isEmpty {
                Text(proposal.reason)
                    .font(.system(size: theme.pointSize(.small)))
                    .foregroundStyle(p.secondaryText)
            }

            Text(ChatCardDisplay.secretSentAs(placement: proposal.placement.rawValue, key: proposal.placementKey, handle: proposal.name))
                .font(.system(size: theme.pointSize(.micro), design: .monospaced))
                .foregroundStyle(p.tertiaryText)

            HStack(spacing: 8) {
                SecureField("Paste secret value…", text: $secretValue)
                    .textFieldStyle(.roundedBorder)
                    .disabled(busy)
                Button("Save secret") { saveSecret() }
                    .buttonStyle(.vesper(.approve))
                    .disabled(busy || secretValue.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
                Button("Decline") { decline() }
                    .buttonStyle(.vesper(.danger))
                    .disabled(busy)
            }

            if let errorMessage {
                Text(errorMessage)
                    .font(.system(size: theme.pointSize(.small)))
                    .foregroundStyle(theme.swiftUIColor("pill-blocked-fg", fallback: .red))
            }
        }
        .padding(12)
        .background(theme.swiftUIColor("surface-sunken", fallback: p.surface), in: RoundedRectangle(cornerRadius: 10))
        .overlay(RoundedRectangle(cornerRadius: 10).stroke(p.border))
    }

    private func saveSecret() {
        let value = secretValue.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !value.isEmpty, !busy else { return }
        busy = true
        errorMessage = nil
        Task {
            do {
                let body = API.NewApiSecret(
                    allowedHosts: [proposal.host],
                    name: proposal.name,
                    placement: proposal.placement,
                    placementKey: proposal.placementKey.isEmpty ? nil : proposal.placementKey,
                    proposalId: proposal.id,
                    value: value
                )
                _ = try await context.store.mutate(
                    API.createApiSecret(body: body),
                    invalidating: QueryInvalidation(resources: ["chats", "secrets"])
                )
                secretValue = ""
            } catch {
                errorMessage = (error as? APIError)?.userMessage ?? error.localizedDescription
            }
            busy = false
        }
    }

    private func decline() {
        guard !busy else { return }
        busy = true
        errorMessage = nil
        Task {
            do {
                _ = try await context.store.mutate(
                    API.declineApiSecretProposal(id: proposal.id),
                    invalidating: QueryInvalidation(resources: ["chats"])
                )
            } catch {
                errorMessage = (error as? APIError)?.userMessage ?? error.localizedDescription
            }
            busy = false
        }
    }
}

// MARK: - Persona & Character Proposal Cards

struct ChatPersonaProposalCardView: View {
    @Environment(NativeScreenContext.self) private var context
    @Environment(\.vesperTheme) private var theme

    let chatId: String
    let proposal: API.PersonaProposal
    @State private var busy = false
    @State private var errorMessage: String?

    var body: some View {
        let p = theme.palette
        let badge = ChatCardDisplay.stateBadge(for: proposal.state.rawValue)
        let canApprove = ChatCardDisplay.canApprovePersonaProposal(
            state: proposal.state.rawValue,
            avatarState: proposal.avatarState?.rawValue
        )

        VStack(alignment: .leading, spacing: 8) {
            HStack(spacing: 10) {
                if let svg = proposal.characterSvg, !svg.isEmpty {
                    PersonaCharacterView(svg: svg, color: proposal.color, state: .idle, size: 40, active: false, framed: true)
                } else {
                    WorkPersonaAvatarView(id: nil, handle: nil, name: proposal.name, size: 36)
                }
                VStack(alignment: .leading, spacing: 2) {
                    Text("New persona: \(proposal.name)")
                        .font(.system(size: theme.pointSize(.body), weight: .semibold))
                    Text("Tone: \(proposal.tone.rawValue)")
                        .font(.system(size: theme.pointSize(.small)))
                        .foregroundStyle(p.secondaryText)
                }
                Spacer(minLength: 8)
                TonePill(label: badge.label, tone: badge.tone.pillTone)
            }

            if !proposal.reason.isEmpty {
                Text(proposal.reason)
                    .font(.system(size: theme.pointSize(.small)))
                    .foregroundStyle(p.secondaryText)
            }

            if proposal.state == .pending {
                HStack(spacing: 8) {
                    Button(proposal.avatarState == .pending ? "Generating avatar…" : "Create persona") {
                        decide(.approve)
                    }
                    .buttonStyle(.vesper(.approve))
                    .disabled(busy || !canApprove)
                    Button("Decline") { decide(.decline) }
                        .buttonStyle(.vesper(.danger))
                        .disabled(busy)
                }
            }

            if let errorMessage {
                Text(errorMessage)
                    .font(.system(size: theme.pointSize(.small)))
                    .foregroundStyle(theme.swiftUIColor("pill-blocked-fg", fallback: .red))
            }
        }
        .padding(12)
        .background(theme.swiftUIColor("surface-sunken", fallback: p.surface), in: RoundedRectangle(cornerRadius: 10))
        .overlay(RoundedRectangle(cornerRadius: 10).stroke(p.border))
    }

    private func decide(_ decision: API.DecidePersonaProposalBody.Decision) {
        guard !busy else { return }
        busy = true
        errorMessage = nil
        Task {
            do {
                _ = try await context.store.mutate(
                    API.decidePersonaProposal(
                        id: chatId,
                        proposalId: proposal.id,
                        body: API.DecidePersonaProposalBody(decision: decision)
                    ),
                    invalidating: QueryInvalidation(resources: ["chats", "personas"])
                )
            } catch {
                errorMessage = (error as? APIError)?.userMessage ?? error.localizedDescription
            }
            busy = false
        }
    }
}

struct ChatPersonaCharacterProposalCardView: View {
    @Environment(NativeScreenContext.self) private var context
    @Environment(\.vesperTheme) private var theme

    let chatId: String
    let proposal: API.PersonaCharacterProposal
    @State private var busy = false
    @State private var errorMessage: String?

    var body: some View {
        let p = theme.palette
        let badge = ChatCardDisplay.stateBadge(for: proposal.state.rawValue)

        VStack(alignment: .leading, spacing: 8) {
            HStack(spacing: 10) {
                PersonaCharacterView(
                    svg: proposal.characterSvg,
                    color: proposal.targetPersona.color,
                    state: .idle,
                    size: 48,
                    active: proposal.state == .pending,
                    framed: true
                )
                VStack(alignment: .leading, spacing: 2) {
                    Text("Character for \(proposal.targetPersona.name)")
                        .font(.system(size: theme.pointSize(.body), weight: .semibold))
                    if !proposal.summary.isEmpty {
                        Text(proposal.summary)
                            .font(.system(size: theme.pointSize(.small)))
                            .foregroundStyle(p.secondaryText)
                    }
                }
                Spacer(minLength: 8)
                TonePill(label: badge.label, tone: badge.tone.pillTone)
            }

            if proposal.state == .pending {
                HStack(spacing: 8) {
                    Button("Apply character") { decide(.approve) }
                        .buttonStyle(.vesper(.approve))
                        .disabled(busy)
                    Button("Decline") { decide(.decline) }
                        .buttonStyle(.vesper(.danger))
                        .disabled(busy)
                }
            }

            if let errorMessage {
                Text(errorMessage)
                    .font(.system(size: theme.pointSize(.small)))
                    .foregroundStyle(theme.swiftUIColor("pill-blocked-fg", fallback: .red))
            }
        }
        .padding(12)
        .background(theme.swiftUIColor("surface-sunken", fallback: p.surface), in: RoundedRectangle(cornerRadius: 10))
        .overlay(RoundedRectangle(cornerRadius: 10).stroke(p.border))
    }

    private func decide(_ decision: API.DecidePersonaCharacterProposalBody.Decision) {
        guard !busy else { return }
        busy = true
        errorMessage = nil
        Task {
            do {
                _ = try await context.store.mutate(
                    API.decidePersonaCharacterProposal(
                        id: chatId,
                        proposalId: proposal.id,
                        body: API.DecidePersonaCharacterProposalBody(decision: decision)
                    ),
                    invalidating: QueryInvalidation(resources: ["chats", "personas"])
                )
            } catch {
                errorMessage = (error as? APIError)?.userMessage ?? error.localizedDescription
            }
            busy = false
        }
    }
}

// MARK: - Canvases Strip

struct ChatCanvasesStripView: View {
    @Environment(NativeScreenContext.self) private var context
    @Environment(\.vesperTheme) private var theme

    let chatId: String
    let canvases: [API.ChatCanvasSummary]

    var body: some View {
        let p = theme.palette
        VStack(alignment: .leading, spacing: 6) {
            Text("Canvases")
                .font(.system(size: theme.pointSize(.micro), weight: .semibold))
                .foregroundStyle(p.tertiaryText)
                .textCase(.uppercase)

            ScrollView(.horizontal, showsIndicators: false) {
                HStack(spacing: 8) {
                    ForEach(canvases, id: \.id) { canvas in
                        Button {
                            context.openInNewTab("/chat/\(chatId)?canvas=\(canvas.id)")
                        } label: {
                            HStack(spacing: 6) {
                                Image(systemName: icon(for: canvas.kind))
                                    .foregroundStyle(p.accent)
                                VStack(alignment: .leading, spacing: 1) {
                                    Text(canvas.title.isEmpty ? "Untitled" : canvas.title)
                                        .font(.system(size: theme.pointSize(.small), weight: .medium))
                                        .foregroundStyle(p.text)
                                        .lineLimit(1)
                                    Text(ChatCardDisplay.canvasKindLabel(canvas.kind.rawValue))
                                        .font(.system(size: theme.pointSize(.micro)))
                                        .foregroundStyle(p.tertiaryText)
                                }
                            }
                            .padding(.horizontal, 10)
                            .padding(.vertical, 6)
                            .background(p.surface, in: RoundedRectangle(cornerRadius: 8))
                            .overlay(RoundedRectangle(cornerRadius: 8).stroke(p.border))
                        }
                        .buttonStyle(.plain)
                    }
                }
            }
        }
    }

    private func icon(for kind: API.ChatCanvasSummary.Kind) -> String {
        switch kind {
        case .design: "square.on.square"
        case .svg: "scribble.variable"
        case .deck: "rectangle.stack"
        default: "doc.richtext"
        }
    }
}

// MARK: - Skill Proposal Card

struct ChatSkillProposalCardView: View {
    @Environment(NativeScreenContext.self) private var context
    @Environment(\.vesperTheme) private var theme

    let proposal: SkillProposal
    var onResolved: (@MainActor () -> Void)? = nil

    @State private var expanded = false
    @State private var busy = false
    @State private var errorMessage: String?

    var body: some View {
        let p = theme.palette
        let targetLabel = proposal.scopeDisplayLabel

        VStack(alignment: .leading, spacing: 8) {
            HStack(spacing: 8) {
                Image(systemName: proposal.isCuratorCleanup ? "sparkles.rectangle.stack" : (proposal.isAutoMined ? "sparkles" : "wand.and.stars"))
                    .foregroundStyle(proposal.isFlagged ? Color.red : p.accent)
                Text(proposal.name)
                    .font(.system(size: theme.pointSize(.body), weight: .semibold, design: .monospaced))
                    .foregroundStyle(p.text)
                Text(targetLabel)
                    .font(.system(size: theme.pointSize(.micro), design: .monospaced))
                    .foregroundStyle(p.secondaryText)
                    .padding(.horizontal, 6)
                    .padding(.vertical, 2)
                    .background(p.background, in: RoundedRectangle(cornerRadius: 4))
                if let sourceLabel = proposal.sourceBadgeLabel {
                    TonePill(label: sourceLabel, tone: "info")
                }
                Spacer(minLength: 8)
                TonePill(
                    label: proposal.isFlagged ? "Guard Flagged" : "Guard Clean",
                    tone: proposal.isFlagged ? "blocked" : "done"
                )
            }

            if !proposal.description.isEmpty {
                Text(proposal.description)
                    .font(.system(size: theme.pointSize(.small)))
                    .foregroundStyle(p.secondaryText)
            }

            if let evidence = proposal.evidenceSummary?.trimmingCharacters(in: .whitespacesAndNewlines),
               !evidence.isEmpty {
                HStack(alignment: .top, spacing: 6) {
                    Image(systemName: "bolt.horizontal.circle")
                        .font(.system(size: 11))
                        .foregroundStyle(p.accent)
                        .padding(.top, 1)
                    Text(evidence)
                        .font(.system(size: theme.pointSize(.micro)))
                        .foregroundStyle(p.secondaryText)
                        .fixedSize(horizontal: false, vertical: true)
                }
                .padding(.horizontal, 8)
                .padding(.vertical, 5)
                .frame(maxWidth: .infinity, alignment: .leading)
                .background(p.background, in: RoundedRectangle(cornerRadius: 6))
            }

            if !proposal.rationale.isEmpty {
                Text(proposal.rationale)
                    .font(.system(size: theme.pointSize(.micro)))
                    .foregroundStyle(p.tertiaryText)
            }

            HStack(spacing: 10) {
                Label(
                    "Resolved skills: \(proposal.resolvedSkillCount)/\(proposal.maxSkills)",
                    systemImage: proposal.hitsCapacity ? "exclamationmark.triangle.fill" : "gauge.medium"
                )
                .font(.system(size: theme.pointSize(.micro), design: .monospaced))
                .foregroundStyle(proposal.hitsCapacity ? Color.orange : p.secondaryText)

                if proposal.hitsCapacity {
                    Text("At MaxSkills cap — adding may truncate")
                        .font(.system(size: theme.pointSize(.micro), weight: .medium))
                        .foregroundStyle(Color.orange)
                }
                Spacer()
                Button(expanded ? "Hide SKILL.md" : "Preview SKILL.md") {
                    withAnimation(.easeInOut(duration: 0.15)) { expanded.toggle() }
                }
                .buttonStyle(.plain)
                .font(.system(size: theme.pointSize(.micro), weight: .medium))
                .foregroundStyle(p.accent)
            }

            if proposal.isFlagged && !proposal.guardFindings.isEmpty {
                VStack(alignment: .leading, spacing: 3) {
                    Text("Pre-stage guard locked approval:")
                        .font(.system(size: theme.pointSize(.micro), weight: .semibold))
                        .foregroundStyle(Color.red)
                    ForEach(proposal.guardFindings, id: \.self) { finding in
                        Text("• \(finding)")
                            .font(.system(size: theme.pointSize(.micro)))
                            .foregroundStyle(Color.red)
                    }
                }
                .padding(8)
                .frame(maxWidth: .infinity, alignment: .leading)
                .background(Color.red.opacity(0.1), in: RoundedRectangle(cornerRadius: 6))
            }

            if expanded {
                Text(proposal.body)
                    .font(.system(size: theme.pointSize(.mono), design: .monospaced))
                    .foregroundStyle(p.text)
                    .padding(8)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .background(p.background, in: RoundedRectangle(cornerRadius: 6))
                    .textSelection(.enabled)
            }

            if proposal.status == "pending" {
                HStack(spacing: 8) {
                    Button(proposal.isCuratorCleanup ? "Approve Removal" : "Approve Skill") {
                        Task { await decide(approve: true) }
                    }
                    .buttonStyle(.vesper(.approve))
                    .disabled(busy || proposal.isFlagged)

                    Button("Reject") {
                        Task { await decide(approve: false) }
                    }
                    .buttonStyle(.vesper(.danger))
                    .disabled(busy)

                    if busy { ProgressView().controlSize(.small) }
                    Spacer()
                }
            }

            if let errorMessage {
                Text(errorMessage)
                    .font(.system(size: theme.pointSize(.micro)))
                    .foregroundStyle(Color.red)
            }
        }
        .padding(12)
        .background(p.surface, in: RoundedRectangle(cornerRadius: 10))
        .overlay(
            RoundedRectangle(cornerRadius: 10)
                .stroke(proposal.isFlagged ? Color.red.opacity(0.45) : p.border)
        )
    }

    private func decide(approve: Bool) async {
        guard let client = context.store.client else { return }
        busy = true
        errorMessage = nil
        defer { busy = false }
        do {
            if approve {
                _ = try await apiSkillProposalsApprove(
                    config: client.rustSessionConfig,
                    transport: client.asRustTransport(),
                    id: proposal.id
                )
            } else {
                _ = try await apiSkillProposalsReject(
                    config: client.rustSessionConfig,
                    transport: client.asRustTransport(),
                    id: proposal.id,
                    reason: nil
                )
            }
            context.store.invalidate(QueryInvalidation(resources: ["skill-proposals", "active-skills", "inbox", "bootstrap"]))
            onResolved?()
        } catch {
            errorMessage = error.localizedDescription
        }
    }
}

// MARK: - Live Skill Learning Inline Banner

struct ChatSkillLearningBannerView: View {
    @Environment(\.vesperTheme) private var theme

    let job: SkillMiningJob

    var body: some View {
        let p = theme.palette
        HStack(spacing: 10) {
            if job.isRunning {
                ProgressView()
                    .controlSize(.small)
            } else {
                Image(systemName: "sparkles")
                    .font(.system(size: 13))
                    .foregroundStyle(p.accent)
            }
            VStack(alignment: .leading, spacing: 2) {
                Text(job.activityHeadline)
                    .font(.system(size: theme.pointSize(.small), weight: .semibold))
                    .foregroundStyle(p.text)
                if let summary = job.payload?.triggerSummary, !summary.isEmpty {
                    Text(summary)
                        .font(.system(size: theme.pointSize(.micro)))
                        .foregroundStyle(p.secondaryText)
                        .lineLimit(2)
                }
            }
            Spacer(minLength: 8)
            TonePill(
                label: job.isRunning ? "Learning" : "Queued",
                tone: job.isRunning ? "info" : "human"
            )
        }
        .padding(.horizontal, 12)
        .padding(.vertical, 9)
        .background(theme.swiftUIColor("surface-sunken", fallback: p.surface), in: RoundedRectangle(cornerRadius: 10))
        .overlay(
            RoundedRectangle(cornerRadius: 10)
                .stroke(job.isRunning ? p.accent.opacity(0.45) : p.border, lineWidth: 1)
        )
    }
}

// MARK: - Compact Chat Header Skill Learning Pill + Popover

struct ChatSkillLearningHeaderPill: View {
    @Environment(NativeScreenContext.self) private var context
    @Environment(\.vesperTheme) private var theme

    let chatId: String
    let jobs: [SkillMiningJob]
    let pendingProposals: [SkillProposal]
    let summary: SkillLearningDisplay.HeaderPillSummary

    @State private var showPopover = false
    @State private var triggering = false
    @State private var triggerError: String?

    var body: some View {
        let p = theme.palette
        Button {
            showPopover.toggle()
        } label: {
            HStack(spacing: 5) {
                if summary.phase == .learning {
                    ProgressView()
                        .controlSize(.mini)
                } else {
                    Image(systemName: summary.phase == .learned ? "wand.and.stars" : "sparkles")
                        .font(.system(size: 10, weight: .semibold))
                        .foregroundStyle(pillAccentColor(palette: p))
                }
                Text(summary.label)
                    .font(.system(size: theme.pointSize(.micro), weight: .semibold))
                    .foregroundStyle(summary.phase == .learning ? p.accent : p.secondaryText)
                    .lineLimit(1)
            }
            .padding(.horizontal, 8)
            .padding(.vertical, 3)
            .background(
                summary.phase == .learning ? p.accent.opacity(0.12) : p.surface,
                in: Capsule()
            )
            .overlay(
                Capsule().stroke(
                    summary.phase == .learning ? p.accent.opacity(0.5) : p.border,
                    lineWidth: 1
                )
            )
        }
        .buttonStyle(.plain)
        .help(summary.detail)
        .popover(isPresented: $showPopover, arrowEdge: .bottom) {
            popoverContent
        }
    }

    private func pillAccentColor(palette p: NativePalette) -> Color {
        switch summary.phase {
        case .learning: return p.accent
        case .queued: return theme.swiftUIColor("state-human", fallback: .orange)
        case .learned: return theme.swiftUIColor("pill-done-fg", fallback: .green)
        }
    }

    private var popoverContent: some View {
        let p = theme.palette
        return VStack(alignment: .leading, spacing: 10) {
            HStack {
                Label("Skill Learning", systemImage: "sparkles")
                    .font(.system(size: theme.pointSize(.body), weight: .semibold))
                    .foregroundStyle(p.text)
                Spacer()
                if summary.pendingProposalCount > 0 {
                    TonePill(label: "\(summary.pendingProposalCount) pending", tone: "done")
                }
            }

            if jobs.isEmpty {
                Text("No background learning passes recorded on this chat yet.")
                    .font(.system(size: theme.pointSize(.small)))
                    .foregroundStyle(p.secondaryText)
            } else {
                VStack(alignment: .leading, spacing: 6) {
                    ForEach(jobs.prefix(5)) { job in
                        HStack(alignment: .top, spacing: 7) {
                            if job.isRunning {
                                ProgressView().controlSize(.mini).padding(.top, 2)
                            } else {
                                Image(systemName: icon(for: job.status))
                                    .font(.system(size: 11))
                                    .foregroundStyle(tint(for: job.status, palette: p))
                                    .padding(.top, 2)
                            }
                            VStack(alignment: .leading, spacing: 2) {
                                Text(job.activityHeadline)
                                    .font(.system(size: theme.pointSize(.small), weight: .medium))
                                    .foregroundStyle(p.text)
                                if let reason = job.skipReason, !reason.isEmpty {
                                    Text(reason)
                                        .font(.system(size: theme.pointSize(.micro), design: .monospaced))
                                        .foregroundStyle(p.tertiaryText)
                                } else if let err = job.lastError, !err.isEmpty {
                                    Text(err)
                                        .font(.system(size: theme.pointSize(.micro)))
                                        .foregroundStyle(Color.red)
                                        .lineLimit(2)
                                }
                            }
                            Spacer(minLength: 4)
                        }
                    }
                }
            }

            if let triggerError {
                Text(triggerError)
                    .font(.system(size: theme.pointSize(.micro)))
                    .foregroundStyle(Color.red)
            }

            Divider()

            HStack {
                Button(triggering ? "Queueing…" : "Learn from this chat now") {
                    Task { await triggerNow() }
                }
                .buttonStyle(.bordered)
                .controlSize(.small)
                .disabled(triggering || jobs.contains(where: \.isActive))
                Spacer()
            }
        }
        .padding(12)
        .frame(width: 310)
    }

    private func icon(for status: String) -> String {
        switch status {
        case "queued": return "clock"
        case "proposed": return "checkmark.circle.fill"
        case "skipped": return "minus.circle"
        case "failed": return "exclamationmark.triangle.fill"
        default: return "sparkles"
        }
    }

    private func tint(for status: String, palette p: NativePalette) -> Color {
        switch status {
        case "queued": return theme.swiftUIColor("state-human", fallback: .orange)
        case "proposed": return theme.swiftUIColor("pill-done-fg", fallback: .green)
        case "failed": return Color.red
        default: return p.secondaryText
        }
    }

    private func triggerNow() async {
        guard let client = context.store.client else { return }
        triggering = true
        triggerError = nil
        defer { triggering = false }
        do {
            _ = try await apiSkillMiningTrigger(
                config: client.rustSessionConfig,
                transport: client.asRustTransport(),
                chatId: chatId,
                note: ""
            )
            context.store.invalidate(QueryInvalidation(resources: ["skill-mining-jobs", "skill-proposals"]))
        } catch {
            triggerError = (error as? APIError)?.userMessage ?? error.localizedDescription
        }
    }
}
