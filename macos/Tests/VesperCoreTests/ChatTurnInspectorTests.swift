import Foundation
import Testing
@testable import VesperCore

@Suite("Chat Turn Inspector Logic")
struct ChatTurnInspectorTests {
    @Test("buildInspectorModel always includes Turn tab with badge count")
    func turnTabPresentWithBadge() throws {
        let json = """
        {
          "id": "m1",
          "seq": 2,
          "role": "assistant",
          "body_md": "Built the tracker at /apps/budget-buddy and updated main.swift.",
          "created_at": "2026-12-03T00:00:00Z",
          "code_changes": [
            {
              "path": "Sources/App.swift",
              "status": "modified",
              "additions": 12,
              "deletions": 3,
              "binary": false,
              "truncated": false,
              "patch": "@@ -1,3 +1,5 @@\\n+let x = 1"
            }
          ]
        }
        """
        let msg = try JSONDecoder().decode(API.ChatMessage.self, from: Data(json.utf8))
        let model = ChatInspectorLogic.buildInspectorModel(
            ChatInspectorLogic.Input(chatId: "chat-1", messages: [msg])
        )
        let turnTab = model.tabs.first { $0.id == ChatInspectorLogic.turnTabId }
        #expect(turnTab != nil)
        #expect(turnTab?.label == "Workbench")
        // 1 touched file + 1 Custom App preview (/apps/budget-buddy) = badge "2"
        #expect(turnTab?.badge?.text == "2")
    }

    @Test("buildTurnSummary deduplicates Custom App slugs and sums diff stats")
    func turnSummaryExtractsFilesAndApps() throws {
        let json = """
        {
          "id": "m2",
          "seq": 4,
          "role": "assistant",
          "body_md": "Open /apps/finance-lab or reload /apps/finance-lab now.",
          "created_at": "2026-12-03T00:00:00Z",
          "code_changes": [
            {"path": "a.go", "status": "added", "additions": 20, "deletions": 0, "binary": false, "truncated": false, "patch": "+package a"},
            {"path": "b.go", "status": "modified", "additions": 5, "deletions": 2, "binary": false, "truncated": false, "patch": "-old\\n+new"}
          ]
        }
        """
        let msg = try JSONDecoder().decode(API.ChatMessage.self, from: Data(json.utf8))
        let summary = ChatInspectorLogic.buildTurnSummary(
            isRunning: true,
            messages: [msg],
            codeReviews: [],
            canvases: []
        )
        #expect(summary.isRunning == true)
        #expect(summary.files.count == 2)
        #expect(summary.totalAdditions == 25)
        #expect(summary.totalDeletions == 2)
        #expect(summary.previews.count == 1)
        #expect(summary.previews.first?.target == "/apps/finance-lab")
        #expect(summary.badgeCount == 3)
    }

    @Test("hasCodeReview detects repo or diff presence and legacy panel ids resolve to Workbench")
    func codeReviewFoldsIntoTurnTab() {
        let review = API.CodeReview(
            commits: [],
            dirty: true,
            files: [
                API.ChatCodeChange(additions: 4, binary: false, deletions: 1, path: "foo.swift", status: .modified, truncated: false),
            ],
            live: true,
            repository: "https://github.com/liamphmurphy/Vesper",
            updatedAt: "2026-12-03T00:00:00Z"
        )
        #expect(ChatInspectorLogic.hasCodeReview(forceShowCode: false, session: nil, codeReviews: [], messages: []) == false)
        #expect(ChatInspectorLogic.hasCodeReview(forceShowCode: true, session: nil, codeReviews: [], messages: []) == true)
        #expect(ChatInspectorLogic.hasCodeReview(forceShowCode: false, session: nil, codeReviews: [review], messages: []) == true)

        let model = ChatInspectorLogic.buildInspectorModel(
            ChatInspectorLogic.Input(
                chatId: "chat-1",
                codeReviews: [review],
                open: true,
                activeTabId: "code"
            )
        )
        #expect(!model.tabs.contains(where: { $0.id == "code" || $0.id == "playground" || $0.id == "activity" }))
        #expect(model.activeTabId == ChatInspectorLogic.turnTabId)
        #expect(model.tabs.first(where: { $0.id == ChatInspectorLogic.turnTabId })?.busy == true)
    }

    @Test("pendingSteers filters pending items and formats anchored file:line labels")
    func steerBannerHelpers() {
        let pending = API.ChatSteer(
            body: "Zero out leaseOwner",
            createdAt: "2026-12-05T03:00:00Z",
            endLineNumber: .value(150),
            filePath: .value("server/internal/runner/microvm_pool.go"),
            id: "s1",
            lineNumber: .value(148),
            messageId: "m1",
            state: .pending
        )
        let delivered = API.ChatSteer(
            body: "Already handled",
            createdAt: "2026-12-05T02:59:00Z",
            id: "s0",
            messageId: "m0",
            state: .delivered
        )
        let out = ChatInspectorLogic.pendingSteers(from: [delivered, pending])
        #expect(out.map(\.id) == ["s1"])
        #expect(ChatInspectorLogic.steerLocationLabel(pending) == "microvm_pool.go:148-150")
        #expect(ChatInspectorLogic.steerLocationLabel(delivered) == nil)
    }
}
