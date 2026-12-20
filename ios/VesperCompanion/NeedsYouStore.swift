import Observation
import SwiftUI
import VesperCore

/// Loads everything waiting on the person and performs the phone's actions on it. One store backs
/// the Needs You list and its detail screens, so an action taken in a detail updates the list.
@MainActor
@Observable
final class NeedsYouStore {
    private(set) var items = CompanionNeedsYouLogic.Snapshot()
    private(set) var loading = false
    private(set) var loadedOnce = false
    var errorMessage: String?
    /// Groups whose source couldn't be read on the last load, named under the list so a quiet
    /// failure isn't mistaken for "nothing waiting".
    private(set) var failedKinds: [CompanionNeedsYouLogic.Kind] = []
    private(set) var busy: Set<String> = []
    private(set) var clearing = false
    private(set) var spaceNamesById: [String: String] = [:]

    var total: Int { CompanionNeedsYouLogic.total(items) }
    var client: APIClient? { connection.apiClient }

    @ObservationIgnored private let connection: CompanionConnectionManager
    @ObservationIgnored private var refreshTask: Task<Void, Never>?

    private struct InboxListResponse: Decodable {
        var items: [InboxItem]
    }

    private static let pushesReq = MissionAPI.listPendingPushRequests()
    private static let prFeedReq = PRWorkbenchAPI.listPRs()
    private static let mailDraftsReq = MailComposeAPI.listDrafts(status: MailDraftStatus.pendingApproval.rawValue, limit: 100)
    private static let calendarReq = CalendarAPI.listProposals(status: "pending", limit: 100)
    private static let knowledgeReq = KnowledgeAPI.listPendingReviews()
    private static let decisionsReq = WarRoomAPI.listDueDecisions()

    init(connection: CompanionConnectionManager) {
        self.connection = connection
    }

    /// Server events arrive in bursts (a run streams many), so reloads wait for a quiet second.
    func scheduleRefresh() {
        refreshTask?.cancel()
        refreshTask = Task { [weak self] in
            try? await Task.sleep(for: .seconds(1))
            guard !Task.isCancelled else { return }
            await self?.load(silent: true)
        }
    }

    func load(silent: Bool = false) async {
        let store = connection.queryStore
        if !loadedOnce {
            items = CompanionNeedsYouLogic.actionable(cachedSnapshot(store))
        }
        guard let client = connection.apiClient else { return }
        if !silent { loading = true }
        defer { loading = false }

        async let inboxResult = Self.fetchInbox(client)
        async let pushes = store.refetch(Self.pushesReq)
        async let prFeed = store.refetch(Self.prFeedReq)
        async let drafts = store.refetch(Self.mailDraftsReq)
        async let calendar = store.refetch(Self.calendarReq)
        async let knowledge = store.refetch(Self.knowledgeReq)
        async let decisions = store.refetch(Self.decisionsReq)
        async let spacesEntry = store.refetch(API.listChatSpaces())

        let inbox = await inboxResult
        let (pushEntry, prEntry, draftEntry, calendarEntry, knowledgeEntry, decisionEntry, loadedSpaces) =
            await (pushes, prFeed, drafts, calendar, knowledge, decisions, spacesEntry)
        if let spaces = loadedSpaces.data?.spaces {
            spaceNamesById = Dictionary(uniqueKeysWithValues: spaces.map { ($0.id, $0.name) })
        }

        var failed: [CompanionNeedsYouLogic.Kind] = []
        var next = items
        switch inbox {
        case .success(let list):
            next.inbox = list
            errorMessage = nil
        case .failure(let error):
            if !silent { errorMessage = (error as? APIError)?.userMessage ?? error.localizedDescription }
            failed.append(.inbox)
        }
        // A source that failed keeps what it showed before rather than dropping its items.
        if let data = pushEntry.data { next.pushRequests = data.requests } else { failed.append(.pushes) }
        if let data = prEntry.data { next.prReviews = data.pendingReviews } else { failed.append(.prReviews) }
        if let data = draftEntry.data { next.mailDrafts = data.drafts } else { failed.append(.mailDrafts) }
        if let data = calendarEntry.data { next.calendarProposals = data.proposals } else { failed.append(.calendar) }
        if let data = knowledgeEntry.data { next.knowledgeReviews = data.reviews } else { failed.append(.knowledge) }
        if let data = decisionEntry.data { next.decisions = data.decisions } else { failed.append(.decisions) }

        items = CompanionNeedsYouLogic.actionable(next)
        failedKinds = failed
        loadedOnce = true
    }

    private func cachedSnapshot(_ store: QueryStore) -> CompanionNeedsYouLogic.Snapshot {
        CompanionNeedsYouLogic.Snapshot(
            inbox: items.inbox,
            pushRequests: store.entry(Self.pushesReq).data?.requests ?? [],
            prReviews: store.entry(Self.prFeedReq).data?.pendingReviews ?? [],
            mailDrafts: store.entry(Self.mailDraftsReq).data?.drafts ?? [],
            calendarProposals: store.entry(Self.calendarReq).data?.proposals ?? [],
            knowledgeReviews: store.entry(Self.knowledgeReq).data?.reviews ?? [],
            decisions: store.entry(Self.decisionsReq).data?.decisions ?? []
        )
    }

    static func fetchInbox(_ client: APIClient) async -> Result<[InboxItem], Error> {
        do {
            return .success(try await client.get("/api/v1/inbox", as: InboxListResponse.self).items)
        } catch {
            return .failure(error)
        }
    }

    func loadInbox(using client: APIClient) async {
        let result = await Self.fetchInbox(client)
        guard !Task.isCancelled, connection.apiClient === client else { return }
        switch result {
        case .success(let inbox):
            items.inbox = CompanionNeedsYouLogic.actionable(.init(inbox: inbox)).inbox
            failedKinds.removeAll { $0 == .inbox }
        case .failure:
            failedKinds = [.inbox]
        }
    }

    func clearInboxSnapshot() {
        items.inbox = []
        failedKinds = []
    }

    // MARK: - Actions

    /// Runs one action keyed by the item's id (so its buttons disable), then reloads.
    /// Returns whether it succeeded; a failure is shown through `errorMessage`.
    @discardableResult
    private func perform(_ id: String, _ work: (APIClient) async throws -> Void) async -> Bool {
        guard let client = connection.apiClient, !busy.contains(id) else { return false }
        busy.insert(id)
        defer { busy.remove(id) }
        do {
            try await work(client)
            errorMessage = nil
            await load(silent: true)
            return true
        } catch {
            errorMessage = (error as? APIError)?.userMessage ?? error.localizedDescription
            return false
        }
    }

    func decide(_ item: InboxItem, approve: Bool) async -> Bool {
        guard let call = NotificationLogic.decisionRequest(CompanionNeedsYouLogic.alert(for: item), approve ? .approve : .deny) else {
            return false
        }
        return await perform(item.id) { try await $0.send(call) }
    }

    func reply(_ item: InboxItem, text: String) async -> Bool {
        false
    }

    func markDone(_ item: InboxItem) async -> Bool {
        await perform(item.id) { try await $0.send(InboxTray.readRequest(item.id)) }
    }

    /// Marks all currently open Inbox Needs You items read/done in a single bulk request.
    func clearInboxNeedsYou() async {
        let ids = items.inbox.map(\.id)
        guard let client = connection.apiClient, !ids.isEmpty, !clearing else { return }
        clearing = true
        defer { clearing = false }
        do {
            try await client.send(InboxTray.readAllRequest(ids))
            errorMessage = nil
            await load(silent: true)
        } catch {
            errorMessage = (error as? APIError)?.userMessage ?? error.localizedDescription
        }
    }

    /// Clears all clearable Needs You items (Inbox marked done, pending pushes/Knowledge reviews/
    /// PR reviews/mail drafts/calendar proposals declined or dismissed). Due War Room decisions
    /// require an outcome and are left intact.
    func clearAllNeedsYou() async {
        let summary = CompanionNeedsYouLogic.clearSummary(items)
        guard let client = connection.apiClient, !summary.isEmpty, !clearing else { return }
        clearing = true
        defer { clearing = false }
        var firstError: Error?

        if !summary.inboxIds.isEmpty || !summary.pushRequestIds.isEmpty || !summary.knowledgeReviewIds.isEmpty {
            do {
                _ = try await client.send(MissionAPI.clear(MissionClearRequest(
                    scope: "all",
                    inboxIds: summary.inboxIds,
                    pushRequestIds: summary.pushRequestIds,
                    knowledgeReviewIds: summary.knowledgeReviewIds,
                    mailTriageIds: []
                )))
            } catch {
                firstError = firstError ?? error
            }
        }
        for id in summary.prReviewIds {
            do {
                _ = try await client.send(PRWorkbenchAPI.rejectReview(reviewId: id))
            } catch {
                firstError = firstError ?? error
            }
        }
        for id in summary.mailDraftIds {
            do {
                _ = try await client.send(MailComposeAPI.rejectDraft(id: id))
            } catch {
                firstError = firstError ?? error
            }
        }
        for id in summary.calendarProposalIds {
            do {
                _ = try await client.send(CalendarAPI.rejectProposal(id: id))
            } catch {
                firstError = firstError ?? error
            }
        }

        if let firstError {
            errorMessage = (firstError as? APIError)?.userMessage ?? firstError.localizedDescription
        } else {
            errorMessage = nil
        }
        await load(silent: true)
    }

    func decideSpaceThreadBudget(
        itemId: String,
        spaceId: String,
        chatId: String,
        body: API.SpaceThreadBudgetDecision
    ) async -> Bool {
        await perform(itemId) { client in
            _ = try await client.send(
                API.decideSpaceThreadBudget(spaceId: spaceId, chatId: chatId, body: body)
            )
        }
    }

    func resolveGoalPause(itemId: String, goalId: String, body: API.GoalResolvePauseRequest) async -> Bool {
        await perform(itemId) { client in
            _ = try await client.send(API.resolveGoalPause(goalId: goalId, body: body))
        }
    }

    func acceptGoalDone(itemId: String, goalId: String) async -> Bool {
        await perform(itemId) { client in
            _ = try await client.send(API.acceptGoalDone(goalId: goalId))
        }
    }

    func stopGoal(itemId: String, goalId: String) async -> Bool {
        await perform(itemId) { client in
            _ = try await client.send(API.stopGoal(goalId: goalId))
        }
    }

    func decideSpaceMemoryProposal(
        itemId: String,
        spaceId: String,
        proposalId: String,
        approve: Bool
    ) async -> Bool {
        await perform(itemId) { client in
            _ = try await client.send(
                API.decideChatSpaceMemoryProposal(
                    spaceId: spaceId,
                    proposalId: proposalId,
                    body: API.SpaceMemoryProposalDecision(decision: approve ? .approve : .reject)
                )
            )
        }
    }

    func decidePush(
        _ request: MissionPushRequest,
        _ decision: API.PushRequestDecision.Decision,
        overrideGates: Bool? = nil
    ) async -> Bool {
        await perform(request.id) { client in
            _ = try await client.send(
                API.decidePushRequest(
                    id: request.id,
                    body: API.PushRequestDecision(decision: decision, overrideGates: overrideGates)
                )
            )
        }
    }

    func remediatePushGates(_ request: MissionPushRequest) async -> Bool {
        await perform(request.id) { client in
            _ = try await client.send(API.remediatePushRequestGates(id: request.id))
        }
    }

    /// Submits the persona's review to GitHub as proposed; the server fills in its event, body and
    /// head commit when they're left empty.
    func submitReview(_ review: PRReviewRecord) async -> Bool {
        await perform(review.id) { _ = try await $0.send(PRWorkbenchAPI.submitReview(reviewId: review.id)) }
    }

    func rejectReview(_ review: PRReviewRecord) async -> Bool {
        await perform(review.id) { _ = try await $0.send(PRWorkbenchAPI.rejectReview(reviewId: review.id)) }
    }

    /// `mode` is "imap_draft" (save to the mailbox's Drafts) or "send" (send over SMTP now).
    func approveDraft(_ draft: MailDraft, mode: String) async -> Bool {
        await perform(draft.id) { _ = try await $0.send(MailComposeAPI.approveDraft(id: draft.id, mode: mode)) }
    }

    func rejectDraft(_ draft: MailDraft) async -> Bool {
        await perform(draft.id) { _ = try await $0.send(MailComposeAPI.rejectDraft(id: draft.id)) }
    }

    func decideProposal(_ proposal: CalendarProposal, approve: Bool) async -> Bool {
        await perform(proposal.id) { client in
            if approve {
                _ = try await client.send(CalendarAPI.approveProposal(id: proposal.id))
            } else {
                _ = try await client.send(CalendarAPI.rejectProposal(id: proposal.id))
            }
        }
    }

    func resolveKnowledge(_ review: PendingKnowledgeReview, accept: Bool) async -> Bool {
        guard let resolution = CompanionNeedsYouLogic.knowledgeResolution(review, accept: accept) else { return false }
        return await perform(review.id) { client in
            switch resolution {
            case .changes(let decisions):
                _ = try await client.send(KnowledgeAPI.resolveReview(id: review.pageId, versionId: review.id, decisions: decisions))
            case .suggestion(let accept):
                _ = try await client.send(API.decideWikiSuggestion(versionId: review.id, decision: accept ? .accept : .reject))
            }
        }
    }

    func resolveKnowledgeChange(_ review: PendingKnowledgeReview, index: Int, accept: Bool) async -> Bool {
        await perform(review.id) { client in
            _ = try await client.send(KnowledgeAPI.resolveReview(
                id: review.pageId,
                versionId: review.id,
                decisions: [KnowledgeReviewDecision(index: index, accept: accept)]
            ))
        }
    }

    func recordOutcome(_ decision: WarRoomDecisionEntry, outcome: WarRoomOutcome, notes: String) async -> Bool {
        let body = RecordWarRoomOutcomeRequest(outcome: outcome.rawValue, outcomeNotes: shNeedsYouNormalizeNotes(notes: notes))
        return await perform(decision.id) { _ = try await WarRoomAPI.recordOutcome(decisionId: decision.id, body: body, using: $0) }
    }
}
