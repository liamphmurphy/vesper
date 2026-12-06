import VesperCore

/// Space Coordinator decisions shared by the Coordinator rail (in a Coordinator chat's inspector),
/// the Space hub's work board (budget-paused rows) and its Context panel (memory proposals).
@MainActor
enum SpaceCoordinatorActions {
    /// Continues (with more tokens or uncapped) or stops a budget-paused child thread.
    static func decideBudget(
        _ context: NativeScreenContext,
        spaceId: String,
        chatId: String,
        body: API.SpaceThreadBudgetDecision
    ) async throws {
        _ = try await context.store.mutate(
            API.decideSpaceThreadBudget(spaceId: spaceId, chatId: chatId, body: body),
            invalidating: QueryInvalidation(resources: ["chat-spaces", "spaces", "chats", "inbox"])
        )
    }

    /// Keeps (approves) or dismisses (rejects) a pending Space memory proposal.
    static func decideMemoryProposal(
        _ context: NativeScreenContext,
        spaceId: String,
        proposalId: String,
        decision: API.SpaceMemoryProposalDecision.Decision
    ) async throws {
        _ = try await context.store.mutate(
            API.decideChatSpaceMemoryProposal(
                spaceId: spaceId,
                proposalId: proposalId,
                body: API.SpaceMemoryProposalDecision(decision: decision)
            ),
            invalidating: QueryInvalidation(resources: ["chat-spaces", "spaces", "memories", "inbox"])
        )
    }

    /// The budget decision for one of the three paused-thread buttons.
    static let continueBudget = API.SpaceThreadBudgetDecision(
        action: .`continue`,
        addTokens: SpaceCoordinatorLogic.defaultContinueTokens
    )
    static let uncapBudget = API.SpaceThreadBudgetDecision(action: .`continue`, uncap: true)
    static let stopBudget = API.SpaceThreadBudgetDecision(action: .stop)

    static func errorMessage(_ error: Error) -> String {
        (error as? APIError)?.userMessage ?? error.localizedDescription
    }
}
