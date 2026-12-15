import AppKit
import SwiftUI
import Testing
import VesperCore
@testable import Vesper

@MainActor
@Suite("Chat change receipts")
struct ChatChangeReceiptTests {
    private func reply(_ seq: Int, files: [API.ChatCodeChange] = []) -> API.ChatMessage {
        API.ChatMessage(
            bodyMd: "Done", codeChanges: files, createdAt: "2026-12-11T10:00:0\(seq)Z",
            id: "reply-\(seq)", role: .assistant, runId: "run", seq: seq, turnSeq: seq
        )
    }

    @Test func useOnlyTheSelectedReplyEvenWhenRunsAreShared() throws {
        let file = API.ChatCodeChange(
            additions: 42, binary: false, deletions: 8, patch: "@@ -1 +1 @@\n-old\n+new",
            path: "one.swift", status: .modified, truncated: false
        )
        let first = reply(3, files: [file])
        let second = reply(6)
        let run = ChatChangeTarget(runId: "run")
        #expect(run.resolved(in: [first])?.files == [file])
        #expect(run.resolved(in: [first, second]) == nil)
        let selected = ChatChangeTarget(runId: "run", message: second)
        let empty = try #require(selected.resolved(in: [first, second]))
        #expect(empty.files.isEmpty)
        #expect(ChatChangeTarget(runId: "other", message: first).files.isEmpty)
    }

    @Test func receiptHasFixedHeightAndEmptyRepliesTakeNoSpace() {
        let context = NativeScreenContext(
            match: NativeRouteMatch(screen: .chatDetail, path: "/chat/c", params: ["id": "c"], query: [:]),
            store: QueryStore()
        ) { _, _ in }
        let files = (1...3).map { index in
            API.ChatCodeChange(additions: 14, binary: false, deletions: index == 1 ? 2 : 3,
                               path: "file-\(index)", status: .modified, truncated: false)
        }
        for width: CGFloat in [332, 584, 768] {
            for changes in [files, []] {
                let host = NSHostingView(rootView: ChatChangeReceipt(
                    target: ChatChangeTarget(runId: "run", message: reply(3, files: changes)), model: ChatScreenModel()
                )
                .frame(width: width)
                .environment(context)
                .environment(\.vesperTheme, ThemeTokens(mode: .dark)))
                #expect(host.fittingSize.height == (changes.isEmpty ? 0 : 44))
            }
        }
    }

    @Test func onlySuccessfulPushesCanFoldIntoTheReply() throws {
        var push = API.PushRequest(
            auto: true, body: "", branch: "feat/chat", commits: [], createdAt: "2026-12-11T10:00:00Z",
            draft: false, files: [], id: "push", prNumber: 1052, prUrl: "https://example.org/pull/1052",
            repository: "example", state: .pending, title: "Update chat"
        )
        for state in API.PushRequest.State.allKnown {
            push.state = state
            #expect(push.canFoldInChat == (state == .pushed))
        }
        push.state = .pushed
        push.error = "A follow-up failed"
        #expect(!push.canFoldInChat)
        push.error = nil
        push.gateReport = API.PRGateReport(
            blockAutoPush: false, checks: [], failedCount: 0, passedCount: 7, requireOverride: false,
            runningCount: 0, skippedCount: 0, status: .passed, totalCount: 7
        )
        #expect(push.canFoldInChat)
        let file = API.ChatCodeChange(additions: 242, binary: false, deletions: 186,
                                      path: "chat.swift", status: .modified, truncated: false)
        let context = NativeScreenContext(
            match: NativeRouteMatch(screen: .chatDetail, path: "/chat/c", params: ["id": "c"], query: [:]),
            store: QueryStore()
        ) { _, _ in }
        let target = ChatChangeTarget(runId: "run", message: reply(3, files: [file]))
        for width: CGFloat in [300, 708] {
            let host = NSHostingView(rootView: ChatReplyResults(target: target, model: ChatScreenModel(), pushes: [push])
                .frame(width: width)
                .environment(context)
                .environment(\.vesperTheme, ThemeTokens(mode: .dark)))
            if width > 600 {
                #expect(host.fittingSize.height == 44)
            } else {
                #expect((45...78).contains(host.fittingSize.height))
            }
            if let dir = ProcessInfo.processInfo.environment["VESPER_UI_SNAPSHOT_DIR"], !dir.isEmpty {
                let url = URL(fileURLWithPath: dir, isDirectory: true)
                try FileManager.default.createDirectory(at: url, withIntermediateDirectories: true)
                host.frame.size = host.fittingSize
                host.layoutSubtreeIfNeeded()
                let rep = try #require(host.bitmapImageRepForCachingDisplay(in: host.bounds))
                host.cacheDisplay(in: host.bounds, to: rep)
                let png = try #require(rep.representation(using: .png, properties: [:]))
                try png.write(to: url.appendingPathComponent("receipt-\(Int(width)).png"))
            }
        }
        push.gateReport?.status = .failed
        #expect(!push.canFoldInChat)
    }

    @Test func testResultsRespectTurnBoundariesAndMissingOutput() {
        let store = QueryStore()
        func call(_ seq: Int) -> API.RunEvent {
            API.RunEvent(at: "2026-12-11T10:00:0\(seq)Z", payload: [
                "id": .string("same"), "tool": .string("Bash"), "input": .object(["command": .string("cargo test")])
            ], seq: seq, type: .init(rawValue: "tool_call"))
        }
        func result(_ seq: Int, failed: Bool) -> API.RunEvent {
            API.RunEvent(at: "2026-12-11T10:00:0\(seq)Z", payload: [
                "id": .string("same"), "output": .string("result \(seq)"), "is_error": .bool(failed)
            ], seq: seq, type: .init(rawValue: "tool_result"))
        }
        store.setData(API.RunEventList(events: [
            call(1), result(2, failed: true), call(4), result(5, failed: false), call(7), result(9, failed: false)
        ]), for: API.listRunEvents(id: "run"))
        let messages = [
            API.ChatMessage(bodyMd: "Start", createdAt: "2026-12-11T10:00:00Z", id: "ask", role: .user, seq: 1),
            reply(3), reply(6), reply(8)
        ]
        let windows = ChatTurnActivity.turnWindows(for: messages)
        let selected = ChatChangeTarget(runId: "run", liveSince: windows[messages[2].id]?.since)
        #expect(selected.resolved(in: messages)?.message?.id == messages[2].id)
        let model = ChatScreenModel()
        model.toggleChanges(selected)
        #expect(model.showingChanges(ChatChangeTarget(runId: "run", message: messages[2], window: windows[messages[2].id])))
        #expect(!model.showingChanges(ChatChangeTarget(runId: "run", message: messages[1], window: windows[messages[1].id])))
        func history(_ message: API.ChatMessage) -> [ChatTestCommand] {
            ChatTestCommand.history(store: store, target: ChatChangeTarget(
                runId: "run", message: message, window: windows[message.id]
            ))
        }
        let first = history(messages[1]), second = history(messages[2]), third = history(messages[3])
        #expect(ChatTestCommand.status(first) == .failed)
        #expect(second.compactMap(\.output) == ["result 5"])
        #expect(ChatTestCommand.status(second) == .done)
        #expect(third.count == 1)
        #expect(third.first?.output == nil)
        #expect(ChatTestCommand.status(third) == nil)
        #expect(ChatTestCommand.status([]) == nil)
    }

    @Test func receiptAndLiveDockToggleIndependentlyWithinOneTab() {
        let model = ChatScreenModel()
        for seq in [3, 6] {
            model.toggleChanges(ChatChangeTarget(runId: "run", message: reply(seq)))
            #expect(model.inspectorOpen)
            #expect(model.inspectorTabId == ChatInspectorLogic.turnTabId)
            #expect(model.changeTarget?.message?.seq == seq)
        }
        model.toggleChanges(ChatChangeTarget(runId: "run"))
        #expect(model.inspectorOpen)
        #expect(model.changeTarget?.message == nil)
        model.toggleChanges(ChatChangeTarget(runId: "run"))
        #expect(!model.inspectorOpen)
        #expect(model.changeTarget == nil)
        model.toggleChanges(ChatChangeTarget(runId: "run"))
        model.resetForChatSwitch()
        #expect(model.changeTarget == nil)
    }
}
