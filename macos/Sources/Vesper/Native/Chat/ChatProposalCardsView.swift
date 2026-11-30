import SwiftUI
import VesperCore

// MARK: - Aggregated Proposals & Canvases Section

struct ChatProposalsSectionView: View {
    let chatId: String
    let approvals: [API.Approval]
    var connectorApprovals: [API.ConnectorApproval] = []
    var secretApprovals: [API.ApiSecretApproval] = []
    var connectorProposals: [API.ConnectorProposal] = []
    let secretProposals: [API.ApiSecretProposal]
    let personaProposals: [API.PersonaProposal]
    let characterProposals: [API.PersonaCharacterProposal]
    let canvases: [API.ChatCanvasSummary]

    private var hasAny: Bool {
        !approvals.isEmpty || !connectorApprovals.isEmpty || !secretApprovals.isEmpty
            || !connectorProposals.isEmpty || !secretProposals.isEmpty
            || !personaProposals.isEmpty || !characterProposals.isEmpty
            || !canvases.isEmpty
    }

    var body: some View {
        if hasAny {
            VStack(alignment: .leading, spacing: 10) {
                ForEach(approvals, id: \.id) { approval in
                    ChatToolApprovalCardView(approval: approval)
                }
                ForEach(connectorApprovals, id: \.id) { approval in
                    ChatConnectorApprovalCardView(approval: approval)
                }
                ForEach(secretApprovals, id: \.id) { approval in
                    ChatSecretApprovalCardView(approval: approval)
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
                if !canvases.isEmpty {
                    ChatCanvasesStripView(chatId: chatId, canvases: canvases)
                }
            }
        }
    }
}

// MARK: - Tool Approval Card

struct ChatToolApprovalCardView: View {
    @Environment(NativeScreenContext.self) private var context
    @Environment(\.vesperTheme) private var theme

    let approval: API.Approval
    @State private var busy = false
    @State private var errorMessage: String?

    var body: some View {
        let p = theme.palette
        let badge = ChatCardDisplay.stateBadge(for: approval.state.rawValue)

        VStack(alignment: .leading, spacing: 8) {
            HStack(spacing: 8) {
                Image(systemName: "hand.raised.fill")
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
                    Button("Approve") { decide(.approve) }
                        .buttonStyle(.vesper(.approve))
                        .disabled(busy)
                    Button("Deny") { decide(.deny) }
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

    private func decide(_ decision: API.DecideApprovalDecision) {
        guard !busy else { return }
        busy = true
        errorMessage = nil
        Task {
            do {
                _ = try await context.store.mutate(
                    API.decideApproval(id: approval.id, decision: decision, body: nil),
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
                Button("Allow once") { decide(.allow) }
                    .buttonStyle(.vesper(.approve))
                    .disabled(busy)
                Button("Always allow") { decide(.always) }
                    .buttonStyle(.vesper(.approveOutline))
                    .disabled(busy)
                Button("Deny") { decide(.deny) }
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

    private func decide(_ decision: API.ConnectorApprovalDecision.Decision) {
        guard !busy else { return }
        busy = true
        errorMessage = nil
        Task {
            defer { busy = false }
            if decision != .deny, let system = context.window()?.app.system {
                guard await system.confirmApproval(scope: .connectorApprovals) else {
                    errorMessage = "Touch ID wasn\u{2019}t confirmed."
                    return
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
                Button("Allow once") { decide(.allow) }
                    .buttonStyle(.vesper(.approve))
                    .disabled(busy)
                if canAlways {
                    Button("Always allow reads") { decide(.always) }
                        .buttonStyle(.vesper(.approveOutline))
                        .disabled(busy)
                }
                Button("Deny") { decide(.deny) }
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

    private func decide(_ decision: API.ConnectorApprovalDecision.Decision) {
        guard !busy else { return }
        busy = true
        errorMessage = nil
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
    @State private var busy = false
    @State private var errorMessage: String?

    var body: some View {
        let p = theme.palette
        let who = proposal.proposedBy?.name ?? "Assistant"
        let needsToken = proposal.authKind == .token

        VStack(alignment: .leading, spacing: 8) {
            HStack(spacing: 8) {
                if let persona = proposal.proposedBy {
                    WorkPersonaAvatarView(id: persona.id, handle: nil, name: persona.name, size: 18)
                } else {
                    Image(systemName: "puzzlepiece.extension.fill")
                        .foregroundStyle(theme.swiftUIColor("state-human", fallback: .orange))
                }
                Text("\(who) wants to add a connector: \(proposal.name)")
                    .font(.system(size: theme.pointSize(.body), weight: .semibold))
                    .foregroundStyle(p.text)
                Spacer(minLength: 8)
                TonePill(label: "Pending", tone: "human")
            }

            Text(proposal.url)
                .font(.system(size: theme.pointSize(.small), design: .monospaced))
                .foregroundStyle(p.secondaryText)
                .textSelection(.enabled)

            if !proposal.reason.isEmpty {
                Text(proposal.reason)
                    .font(.system(size: theme.pointSize(.small)))
                    .foregroundStyle(p.secondaryText)
            }

            HStack(spacing: 8) {
                if needsToken {
                    SecureField("Paste bearer token…", text: $token)
                        .textFieldStyle(.roundedBorder)
                        .disabled(busy)
                }
                Button(proposal.authKind == .oauth ? "Connect & sign in" : "Connect") { connect() }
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

    private func connect() {
        guard !busy else { return }
        let trimmedToken = token.trimmingCharacters(in: .whitespacesAndNewlines)
        if proposal.authKind == .token && trimmedToken.isEmpty { return }
        busy = true
        errorMessage = nil
        Task {
            defer { busy = false }
            do {
                let body = API.NewConnector(
                    authKind: API.NewConnector.AuthKind(rawValue: proposal.authKind.rawValue),
                    name: proposal.name,
                    proposalId: proposal.id,
                    token: proposal.authKind == .token ? trimmedToken : nil,
                    url: proposal.url
                )
                let created = try await context.store.mutate(
                    API.createConnector(body: body),
                    invalidating: QueryInvalidation(resources: ["chats", "connectors"])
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
    let requests: [API.PushRequest]

    var body: some View {
        VStack(alignment: .leading, spacing: 10) {
            ForEach(requests, id: \.id) { request in
                ChatPushRequestCardView(request: request)
            }
        }
        .frame(maxWidth: 720, alignment: .leading)
        .padding(.leading, 32)
    }
}

struct ChatPushRequestCardView: View {
    @Environment(NativeScreenContext.self) private var context
    @Environment(\.vesperTheme) private var theme

    let request: API.PushRequest
    @State private var busy = false
    @State private var errorMessage: String?

    var body: some View {
        let p = theme.palette
        let badge = ChatCardDisplay.stateBadge(for: request.state.rawValue)

        VStack(alignment: .leading, spacing: 8) {
            HStack(spacing: 8) {
                Image(systemName: "arrow.up.circle.fill")
                    .foregroundStyle(p.accent)
                VStack(alignment: .leading, spacing: 2) {
                    Text(request.title.isEmpty ? "Push request" : request.title)
                        .font(.system(size: theme.pointSize(.body), weight: .semibold))
                        .foregroundStyle(p.text)
                    Text(ChatCardDisplay.pushSummary(
                        branch: request.branch,
                        commitCount: request.commits.count,
                        fileCount: request.files.count
                    ))
                    .font(.system(size: theme.pointSize(.small), design: .monospaced))
                    .foregroundStyle(p.secondaryText)
                }
                Spacer(minLength: 8)
                TonePill(label: badge.label, tone: badge.tone.pillTone)
            }

            if !request.repository.isEmpty {
                Text(request.repository)
                    .font(.system(size: theme.pointSize(.micro)))
                    .foregroundStyle(p.tertiaryText)
            }

            if let err = request.error, !err.isEmpty {
                Text(err)
                    .font(.system(size: theme.pointSize(.small)))
                    .foregroundStyle(theme.swiftUIColor("pill-blocked-fg", fallback: .red))
            }

            HStack(spacing: 8) {
                if request.state == .pending {
                    Button("Push & open PR") { decide(.push) }
                        .buttonStyle(.vesper(.approve))
                        .disabled(busy)
                    Button("Always allow repo") { decide(.always) }
                        .buttonStyle(.vesper(.approveOutline))
                        .disabled(busy)
                    Button("Decline") { decide(.deny) }
                        .buttonStyle(.vesper(.danger))
                        .disabled(busy)
                }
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

    private func decide(_ decision: API.PushRequestDecision.Decision) {
        guard !busy else { return }
        busy = true
        errorMessage = nil
        Task {
            do {
                _ = try await context.store.mutate(
                    API.decidePushRequest(id: request.id, body: API.PushRequestDecision(decision: decision)),
                    invalidating: QueryInvalidation(resources: ["chats", "inbox"])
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
