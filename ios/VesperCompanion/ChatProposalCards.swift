import SwiftUI
import VesperCore

// MARK: - Proposals Section

/// The chat's pending persona and character proposals, loaded by the section itself so a chat
/// screen only has to place it. Connector and API-secret proposals aren't listed here: the server
/// refuses companion tokens on their routes (`companionBlockedPrefixes`), so the phone can't see
/// them, let alone approve them. Tool approvals and push requests have their own cards.
struct ChatProposalsSectionView: View {
    let chatId: String
    let client: APIClient?
    /// Changes whenever the chat refreshes, so new proposals appear without reopening the chat.
    var refreshToken: Int = 0

    @State private var personaProposals: [API.PersonaProposal] = []
    @State private var characterProposals: [API.PersonaCharacterProposal] = []

    var body: some View {
        // Always present (even when empty) so `.task` runs and finds proposals that arrive later.
        VStack(alignment: .leading, spacing: 10) {
            ForEach(personaProposals, id: \.id) { proposal in
                ChatPersonaProposalCardView(chatId: chatId, proposal: proposal, client: client) {
                    Task { await load() }
                }
            }
            ForEach(characterProposals, id: \.id) { proposal in
                ChatCharacterProposalCardView(chatId: chatId, proposal: proposal, client: client) {
                    Task { await load() }
                }
            }
        }
        .task(id: "\(chatId)#\(refreshToken)") { await load() }
    }

    private func load() async {
        guard let client else { return }
        async let personas = try? client.send(API.listPersonaProposals(id: chatId))
        async let characters = try? client.send(API.listPersonaCharacterProposals(id: chatId))
        let (p, c) = await (personas, characters)
        if let p { personaProposals = p.proposals.filter { $0.state.rawValue == "pending" } }
        if let c { characterProposals = c.proposals.filter { $0.state.rawValue == "pending" } }
    }
}

// MARK: - Persona Proposal

struct ChatPersonaProposalCardView: View {
    let chatId: String
    let proposal: API.PersonaProposal
    let client: APIClient?
    let onDecided: () -> Void

    @State private var busy = false
    @State private var errorMessage: String?

    var body: some View {
        let canApprove = ChatCardDisplay.canApprovePersonaProposal(
            state: proposal.state.rawValue,
            avatarState: proposal.avatarState?.rawValue
        )
        VStack(alignment: .leading, spacing: 8) {
            HStack(spacing: 10) {
                avatar
                VStack(alignment: .leading, spacing: 2) {
                    Text("New persona: \(proposal.name)")
                        .font(.subheadline.weight(.semibold))
                    Text("Tone: \(proposal.tone.rawValue.capitalized)\(proposal.proposedBy.map { " · proposed by \($0.name)" } ?? "")")
                        .font(.caption)
                        .foregroundStyle(.secondary)
                }
                Spacer(minLength: 6)
                ChatMediaBadge(label: "Pending", tone: .human)
            }

            if !proposal.reason.isEmpty {
                Text(proposal.reason)
                    .font(.caption)
                    .foregroundStyle(.secondary)
            }
            if !proposal.customInstructions.isEmpty {
                DisclosureGroup("Instructions") {
                    Text(proposal.customInstructions)
                        .font(.caption)
                        .foregroundStyle(.secondary)
                        .frame(maxWidth: .infinity, alignment: .leading)
                        .padding(.top, 4)
                }
                .font(.caption.weight(.medium))
            }

            ChatProposalDecisionButtons(
                approveLabel: proposal.avatarState?.rawValue == "pending" ? "Generating Avatar…" : "Create Persona",
                busy: busy,
                canApprove: canApprove && client != nil,
                onApprove: { decide(.approve) },
                onDecline: { decide(.decline) }
            )

            if let errorMessage {
                Text(errorMessage)
                    .font(.caption2)
                    .foregroundStyle(.red)
            }
        }
        .padding(12)
        .background(Color(.secondarySystemBackground), in: RoundedRectangle(cornerRadius: 12))
    }

    @ViewBuilder
    private var avatar: some View {
        if let attachmentId = proposal.avatarAttachmentId, proposal.avatarState?.rawValue == "ready" {
            AuthenticatedRemoteImage(
                client: client,
                path: "/api/v1/chat-attachments/\(APIPath.escape(attachmentId))/content",
                contentMode: .fill,
                maxHeight: 40,
                allowFullscreen: false
            )
            .frame(width: 40, height: 40)
            .clipShape(Circle())
        } else if let svg = proposal.characterSvg, !svg.isEmpty {
            ChatPersonaCharacterView(svg: svg, color: proposal.color)
                .frame(width: 40, height: 40)
        } else {
            Circle()
                .fill(RGBA(hex: proposal.color).map(Color.init(sceneRGBA:)) ?? .accentColor)
                .frame(width: 40, height: 40)
                .overlay(Text(String(proposal.name.prefix(1))).font(.headline).foregroundStyle(.white))
        }
    }

    private func decide(_ decision: API.DecidePersonaProposalBody.Decision) {
        guard let client, !busy else { return }
        busy = true
        errorMessage = nil
        Task {
            defer { busy = false }
            do {
                _ = try await client.send(API.decidePersonaProposal(
                    id: chatId,
                    proposalId: proposal.id,
                    body: API.DecidePersonaProposalBody(decision: decision)
                ))
                onDecided()
            } catch {
                errorMessage = (error as? APIError)?.userMessage ?? error.localizedDescription
            }
        }
    }
}

// MARK: - Character Proposal

struct ChatCharacterProposalCardView: View {
    let chatId: String
    let proposal: API.PersonaCharacterProposal
    let client: APIClient?
    let onDecided: () -> Void

    @State private var busy = false
    @State private var errorMessage: String?

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            HStack(spacing: 10) {
                ChatPersonaCharacterView(svg: proposal.characterSvg, color: proposal.targetPersona.color)
                    .frame(width: 48, height: 48)
                VStack(alignment: .leading, spacing: 2) {
                    Text("Character for \(proposal.targetPersona.name)")
                        .font(.subheadline.weight(.semibold))
                    if !proposal.summary.isEmpty {
                        Text(proposal.summary)
                            .font(.caption)
                            .foregroundStyle(.secondary)
                    }
                }
                Spacer(minLength: 6)
                ChatMediaBadge(label: "Pending", tone: .human)
            }

            ChatProposalDecisionButtons(
                approveLabel: "Apply Character",
                busy: busy,
                canApprove: client != nil,
                onApprove: { decide(.approve) },
                onDecline: { decide(.decline) }
            )

            if let errorMessage {
                Text(errorMessage)
                    .font(.caption2)
                    .foregroundStyle(.red)
            }
        }
        .padding(12)
        .background(Color(.secondarySystemBackground), in: RoundedRectangle(cornerRadius: 12))
    }

    private func decide(_ decision: API.DecidePersonaCharacterProposalBody.Decision) {
        guard let client, !busy else { return }
        busy = true
        errorMessage = nil
        Task {
            defer { busy = false }
            do {
                _ = try await client.send(API.decidePersonaCharacterProposal(
                    id: chatId,
                    proposalId: proposal.id,
                    body: API.DecidePersonaCharacterProposalBody(decision: decision)
                ))
                onDecided()
            } catch {
                errorMessage = (error as? APIError)?.userMessage ?? error.localizedDescription
            }
        }
    }
}

// MARK: - Shared Pieces

struct ChatProposalDecisionButtons: View {
    let approveLabel: String
    let busy: Bool
    let canApprove: Bool
    let onApprove: () -> Void
    let onDecline: () -> Void

    var body: some View {
        HStack(spacing: 8) {
            Button(approveLabel, action: onApprove)
                .buttonStyle(.borderedProminent)
                .tint(.green)
                .disabled(busy || !canApprove)
            Button("Decline", role: .destructive, action: onDecline)
                .buttonStyle(.bordered)
                .disabled(busy)
            if busy {
                ProgressView().controlSize(.small)
            }
        }
        .font(.caption.weight(.semibold))
        .controlSize(.small)
    }
}

/// A persona character drawn still with the shared rig (the desktop animates it; a static frame
/// is enough to judge a proposal).
struct ChatPersonaCharacterView: View {
    let svg: String
    let color: String

    var body: some View {
        if let rig = PersonaCharacterRig(svg: svg, color: color) {
            Canvas { context, size in
                context.withCGContext { cg in
                    rig.draw(state: .idle, at: 0, in: cg, rect: CGRect(origin: .zero, size: size))
                }
            }
            .background(Color.secondary.opacity(0.08), in: RoundedRectangle(cornerRadius: 8))
        } else {
            RoundedRectangle(cornerRadius: 8)
                .fill(RGBA(hex: color).map(Color.init(sceneRGBA:)) ?? .secondary.opacity(0.2))
        }
    }
}
