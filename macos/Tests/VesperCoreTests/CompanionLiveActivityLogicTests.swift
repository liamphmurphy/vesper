import Foundation
import Testing
@testable import VesperCore

@Suite("CompanionLiveActivityLogic")
struct CompanionLiveActivityLogicTests {
    @Test("Decodes Go APNs start attributes and content-state with omitted optional fields")
    func decodeAPNSWirePayloads() throws {
        // Exact JSON emitted by Go's push.LiveActivityAttributes (with omitempty fields absent).
        let attrsJSON = """
        {
          "run_id": "11111111-1111-1111-1111-111111111111",
          "title": "Ship Live Activities",
          "harness": "claude-code",
          "agent_name": "Judy",
          "purpose": "ticket",
          "started_at": 1760000000
        }
        """
        // ActivityKit uses a vanilla JSONDecoder() with default key & date strategies.
        let attrs = try JSONDecoder().decode(
            AgentRunLiveActivityAttributesPayload.self,
            from: Data(attrsJSON.utf8)
        )
        #expect(attrs.runID == "11111111-1111-1111-1111-111111111111")
        #expect(attrs.title == "Ship Live Activities")
        #expect(attrs.agentName == "Judy")
        #expect(attrs.ticketKey == "")
        #expect(attrs.chatID == nil)
        #expect(attrs.startedAtEpoch == 1_760_000_000)
        #expect(attrs.startedAt == Date(timeIntervalSince1970: 1_760_000_000))

        // Exact JSON emitted by Go's push.LiveActivityContentState (current_step omitted).
        let stateJSON = """
        {
          "state": "waiting",
          "status_label": "Waiting for approval",
          "tool_calls": 14,
          "steps_done": 2,
          "steps_total": 5,
          "needs_attention": true,
          "updated_at": 1760000120
        }
        """
        let state = try JSONDecoder().decode(
            AgentRunLiveActivityState.self,
            from: Data(stateJSON.utf8)
        )
        #expect(state.state == "waiting")
        #expect(state.statusLabel == "Waiting for approval")
        #expect(state.currentStep == "")
        #expect(state.toolCalls == 14)
        #expect(state.stepsDone == 2)
        #expect(state.stepsTotal == 5)
        #expect(state.needsAttention == true)
        #expect(state.progressFraction == 0.4)
        #expect(state.isTerminal == false)
    }

    @Test("Builds token registration and clear API calls")
    func tokenRequests() {
        let startCall = CompanionLiveActivityLogic.registerStartTokenRequest(
            token: "aabbcc",
            environment: "sandbox"
        )
        #expect(startCall.method == "PUT")
        #expect(startCall.path == "/api/v1/companion/live-activity-start-token")
        #expect(startCall.body["token"] == .string("aabbcc"))
        #expect(startCall.body["environment"] == .string("sandbox"))

        let clearStart = CompanionLiveActivityLogic.clearStartTokenRequest()
        #expect(clearStart.method == "DELETE")
        #expect(clearStart.path == "/api/v1/companion/live-activity-start-token")

        let runID = "11111111-1111-1111-1111-111111111111"
        let runCall = CompanionLiveActivityLogic.registerActivityTokenRequest(runID: runID, token: "ddeeff")
        #expect(runCall?.method == "PUT")
        #expect(runCall?.path == "/api/v1/companion/live-activities/\(runID)/token")
        #expect(runCall?.body["token"] == .string("ddeeff"))

        #expect(CompanionLiveActivityLogic.registerActivityTokenRequest(runID: "not-a-uuid", token: "ddeeff") == nil)
        #expect(CompanionLiveActivityLogic.clearActivityTokenRequest(runID: "not-a-uuid") == nil)
        #expect(CompanionLiveActivityLogic.clearActivityTokenRequest(runID: runID)?.method == "DELETE")
    }

    @Test("Routes deep links to chat, run, or mission fallback and validates against DeepLinks.parse")
    func deepLinks() {
        let runID = "11111111-1111-1111-1111-111111111111"
        let chatID = "22222222-2222-2222-2222-222222222222"

        let chatURL = CompanionLiveActivityLogic.deepLinkURL(runID: runID, chatID: chatID)
        #expect(chatURL.absoluteString == "vesper://chat/\(chatID)")
        #expect(DeepLinks.parse(chatURL.absoluteString) == .ok(.navigate(path: "/chat/\(chatID)")))

        let runURL = CompanionLiveActivityLogic.deepLinkURL(runID: runID, chatID: nil)
        #expect(runURL.absoluteString == "vesper://run/\(runID)")
        #expect(DeepLinks.parse(runURL.absoluteString) == .ok(.navigate(path: "/runs/\(runID)")))

        let fallback = CompanionLiveActivityLogic.deepLinkURL(runID: "bad", chatID: nil)
        #expect(fallback.absoluteString == "vesper://mission")
        #expect(DeepLinks.parse(fallback.absoluteString) == .ok(.navigate(path: "/mission")))
    }

    @Test("Filters local Live Activity candidates and computes compact badges")
    func localTrackingAndBadges() throws {
        let now = Date(timeIntervalSince1970: 1_760_000_010)
        let recentISO = ISO8601DateFormatter().string(from: now.addingTimeInterval(-1))
        let olderISO = ISO8601DateFormatter().string(from: now.addingTimeInterval(-8))

        let quickChat = makeRun(purpose: .chat, state: .running, startedAt: recentISO, toolCalls: 0)
        #expect(CompanionLiveActivityLogic.shouldTrackLocally(quickChat, now: now) == false)

        let toolChat = makeRun(purpose: .chat, state: .running, startedAt: recentISO, toolCalls: 1)
        #expect(CompanionLiveActivityLogic.shouldTrackLocally(toolChat, now: now) == true)

        let longChat = makeRun(purpose: .chat, state: .running, startedAt: olderISO, toolCalls: 0)
        #expect(CompanionLiveActivityLogic.shouldTrackLocally(longChat, now: now) == true)

        let ticketRun = makeRun(purpose: .ticket, state: .running, startedAt: recentISO, toolCalls: 0)
        #expect(CompanionLiveActivityLogic.shouldTrackLocally(ticketRun, now: now) == true)

        let doneRun = makeRun(purpose: .ticket, state: .completed, startedAt: olderISO, toolCalls: 5)
        #expect(CompanionLiveActivityLogic.shouldTrackLocally(doneRun, now: now) == false)

        let activeState = AgentRunLiveActivityState(
            state: "running",
            statusLabel: "Working",
            stepsDone: 2,
            stepsTotal: 4
        )
        #expect(CompanionLiveActivityLogic.compactTrailingBadge(for: activeState) == "2/4")

        let attentionState = AgentRunLiveActivityState(
            state: "waiting",
            statusLabel: "Waiting for approval",
            needsAttention: true
        )
        #expect(CompanionLiveActivityLogic.compactTrailingBadge(for: attentionState) == "Needs You")
        #expect(CompanionLiveActivityLogic.statusSymbol(for: attentionState, harness: "claude-code") == "exclamationmark.circle.fill")

        let completedState = AgentRunLiveActivityState(state: "completed", statusLabel: "Completed")
        #expect(completedState.isTerminal == true)
        #expect(CompanionLiveActivityLogic.compactTrailingBadge(for: completedState) == "Done")
    }

    @Test("Reconcile plan ends finished activities first so new runs aren't blocked by the 3-activity cap")
    func reconcileEndsFinishedBeforeStartingNew() {
        let now = Date(timeIntervalSince1970: 1_760_000_010)
        let startedISO = ISO8601DateFormatter().string(from: now.addingTimeInterval(-10))

        let runLive1 = makeRun(id: "run-live-1", purpose: .ticket, state: .running, startedAt: startedISO, toolCalls: 2)
        let runLive2 = makeRun(id: "run-live-2", purpose: .ticket, state: .running, startedAt: startedISO, toolCalls: 2)
        let runNew = makeRun(id: "run-new", purpose: .ticket, state: .running, startedAt: startedISO, toolCalls: 1)

        // 3 existing non-terminal activities, one of which ("run-finished") just left the live set.
        let existing: [CompanionLiveActivityLogic.ExistingActivitySnapshot] = [
            .init(activityID: "act-fin", runID: "run-finished", isTerminal: false, updatedAtEpoch: 100),
            .init(activityID: "act-1", runID: "run-live-1", isTerminal: false, updatedAtEpoch: 101),
            .init(activityID: "act-2", runID: "run-live-2", isTerminal: false, updatedAtEpoch: 102),
        ]

        let plan = CompanionLiveActivityLogic.planReconcile(
            existing: existing,
            liveRuns: [runLive1, runLive2, runNew],
            now: now
        )

        #expect(plan.finishedActivitiesToEnd.map(\.activityID) == ["act-fin"])
        #expect(plan.duplicateActivitiesToEnd.isEmpty)
        #expect(plan.remainingLiveCount == 2)
        #expect(plan.primaryActivityIDByRunID == ["run-live-1": "act-1", "run-live-2": "act-2"])
        #expect(plan.runIDsToStart == ["run-new"])
    }

    @Test("Reconcile plan deduplicates per-run activities and frees slots for new runs")
    func reconcileDeduplicatesAndFreesSlots() {
        let now = Date(timeIntervalSince1970: 1_760_000_010)
        let startedISO = ISO8601DateFormatter().string(from: now.addingTimeInterval(-10))

        let runLive1 = makeRun(id: "run-live-1", purpose: .ticket, state: .running, startedAt: startedISO, toolCalls: 2)
        let runLive2 = makeRun(id: "run-live-2", purpose: .ticket, state: .running, startedAt: startedISO, toolCalls: 2)
        let runNew = makeRun(id: "run-new", purpose: .ticket, state: .running, startedAt: startedISO, toolCalls: 1)

        // Two activities for "run-live-1", one for "run-live-2" (3 total), plus two duplicates for a finished run.
        let existing: [CompanionLiveActivityLogic.ExistingActivitySnapshot] = [
            .init(activityID: "act-1-old", runID: "run-live-1", isTerminal: false, updatedAtEpoch: 100),
            .init(activityID: "act-1-new", runID: "run-live-1", isTerminal: false, updatedAtEpoch: 200),
            .init(activityID: "act-2", runID: "run-live-2", isTerminal: false, updatedAtEpoch: 150),
            .init(activityID: "act-fin-a", runID: "run-finished", isTerminal: false, updatedAtEpoch: 90),
            .init(activityID: "act-fin-b", runID: "run-finished", isTerminal: false, updatedAtEpoch: 95),
        ]

        let plan = CompanionLiveActivityLogic.planReconcile(
            existing: existing,
            liveRuns: [runLive1, runLive2, runNew],
            now: now
        )

        #expect(plan.finishedActivitiesToEnd.map(\.activityID) == ["act-fin-a", "act-fin-b"])
        #expect(plan.duplicateActivitiesToEnd.map(\.activityID) == ["act-1-old"])
        #expect(plan.primaryActivityIDByRunID == ["run-live-1": "act-1-new", "run-live-2": "act-2"])
        #expect(plan.remainingLiveCount == 2)
        #expect(plan.runIDsToStart == ["run-new"])
    }

    private func makeRun(
        id: String = "11111111-1111-1111-1111-111111111111",
        purpose: API.Run.Purpose,
        state: API.Run.State,
        startedAt: String,
        toolCalls: Int
    ) -> API.Run {
        let json = """
        {
          "id": "\(id)",
          "agent": { "id": "33333333-3333-3333-3333-333333333333", "name": "Judy", "handle": "judy", "color_index": 0 },
          "approval_scopes": [],
          "cost_usd": 0,
          "harness": "claude-code",
          "input_tokens": 0,
          "mode": "managed",
          "model": "claude-sonnet-4-6",
          "output_tokens": 0,
          "plan": [],
          "purpose": "\(purpose.rawValue)",
          "scopes": [],
          "started_at": "\(startedAt)",
          "state": "\(state.rawValue)",
          "ticket_key": "PAY-7",
          "tool_calls": \(toolCalls),
          "work_title": "Ship Live Activities"
        }
        """
        return try! JSONDecoder().decode(API.Run.self, from: Data(json.utf8))
    }
}
