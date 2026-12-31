import Foundation
import VesperCore
import WatchConnectivity

@MainActor
final class WispWatchBridge: NSObject, WCSessionDelegate {
    static let shared = WispWatchBridge()
    private var snapshot: WispWatchSnapshot?
    private var deciding = Set<String>()

    func activate() {
        guard WCSession.isSupported() else { return }
        let session = WCSession.default
        session.delegate = self
        session.activate()
    }

    func publish(_ snapshot: WispWatchSnapshot?) {
        self.snapshot = snapshot
        guard WCSession.isSupported() else { return }
        let session = WCSession.default
        guard session.activationState == .activated, session.isWatchAppInstalled else { return }
        let data = snapshot.flatMap { try? JSONEncoder().encode($0) } ?? Data()
        try? session.updateApplicationContext([WispWatchSnapshot.contextKey: data])
    }

    nonisolated func session(
        _ session: WCSession, activationDidCompleteWith activationState: WCSessionActivationState, error: Error?
    ) {
        guard activationState == .activated else { return }
        Task { @MainActor in self.publish(self.snapshot) }
    }

    nonisolated func sessionWatchStateDidChange(_ session: WCSession) {
        Task { @MainActor in self.publish(self.snapshot) }
    }

    nonisolated func sessionDidBecomeInactive(_ session: WCSession) {}

    nonisolated func sessionDidDeactivate(_ session: WCSession) {
        Task { @MainActor in self.activate() }
    }

    nonisolated func session(
        _ session: WCSession, didReceiveMessageData messageData: Data, replyHandler: @escaping (Data) -> Void
    ) {
        // The delegate's reply block can be called after this method returns.
        nonisolated(unsafe) let reply = replyHandler
        Task { @MainActor in
            let response = await self.respond(to: messageData)
            reply((try? JSONEncoder().encode(response)) ?? Data())
        }
    }

    private func respond(to data: Data) async -> WispWatchReply {
        do {
            guard let request = try? JSONDecoder().decode(WispWatchRequest.self, from: data) else {
                throw WispError.watchMessage
            }
            let connection = CompanionServices.connection
            guard let client = connection.apiClient else { throw WispError.disconnected }
            switch request {
            case .draft(let text):
                let router = AppRouter.shared
                guard router.wispDraftRequest == nil else {
                    return WispWatchReply(error: "Finish the open draft on iPhone first.")
                }
                let input = try API.DraftPersonaTaskBody.make(prompt: text, personaID: nil,
                                                              timezone: TimeZone.current.identifier, retry: nil)
                router.openWisps()
                router.wispDraftRequest = WispDraftRequest(prompt: input.prompt)
                return WispWatchReply(draftOpened: true)
            case .review:
                return try await readDecisions(using: client)
            case .decide(let reviewed, let action):
                guard deciding.insert(reviewed.id).inserted else { throw WispError.decisionChanged }
                defer { deciding.remove(reviewed.id) }
                let fresh = try await readDecisions(using: client)
                guard fresh.decisions.contains(reviewed), connection.apiClient === client else {
                    throw WispError.decisionChanged
                }
                let payload = CompanionPushPayload(itemID: reviewed.id, kind: "approval")
                let actionID = action == .approve ? CompanionPushAction.approve : CompanionPushAction.decline
                guard let call = CompanionPushLogic.actionRequest(for: payload, actionIdentifier: actionID) else {
                    throw WispError.decisionChanged
                }
                _ = try await client.send(call)
                Task { await WispsStore.shared.refresh(connection) }
                // Return the server's decision even if the follow-up refresh fails.
                return WispWatchReply(decisions: fresh.decisions.filter { $0.id != reviewed.id })
            }
        } catch {
            return WispWatchReply(error: WispsStore.message(error))
        }
    }

    private func readDecisions(using client: APIClient) async throws -> WispWatchReply {
        async let feed = client.send(WispAPI.list)
        async let inbox = NeedsYouStore.fetchInbox(client)
        let (response, result) = try await (feed, inbox)
        guard CompanionServices.connection.apiClient === client else { throw WispError.disconnected }
        let items = WispsStore.wispDecisions(try result.get(), wisps: response.tasks)
        let decisions = items.compactMap { item -> WispWatchDecision? in
            guard CompanionNeedsYouLogic.canDecide(item),
                  let summary = item.summary, !summary.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
            else { return nil }
            return WispWatchDecision(id: item.id, title: item.title, summary: summary,
                                     requestedBy: item.agent?.handle, createdAt: item.createdAt)
        }
        let snapshot = WispsStore.status(wisps: response.tasks, decisions: items)
        publish(snapshot)
        return WispWatchReply(decisions: decisions, status: snapshot)
    }
}
