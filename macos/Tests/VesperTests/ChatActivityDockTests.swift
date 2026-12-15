import AppKit
import SwiftUI
import Testing
import VesperCore
@testable import Vesper

@MainActor
@Suite("Chat activity dock")
struct ChatActivityDockTests {
    private let turn = ChatDockFeed.Turn(chatId: "chat", runId: "run", since: "start")

    private var progress: ChatPlanProgress {
        let steps = [
            ChatTurnStep(key: "one", title: "Read the player", state: .done),
            ChatTurnStep(key: "two", title: "Update controls", state: .done),
            ChatTurnStep(key: "three", title: "Check playback", state: .active),
            ChatTurnStep(key: "four", title: "Review", state: .planned),
        ]
        return ChatPlanProgress(steps: steps, completed: 2, failed: 0, total: 4, activeStep: steps[2])
    }

    @Test func transientStateIsScopedToTheChatAndTurn() {
        let feed = ChatDockFeed()
        feed.latest = .init(turn: turn, title: "Reading", plan: progress)
        #expect(feed.snapshot(for: turn).title == "Reading")
        for other in [
            ChatDockFeed.Turn(chatId: "other", runId: "run", since: "start"),
            .init(chatId: "chat", runId: "next", since: "start"),
            .init(chatId: "chat", runId: "run", since: "later"),
        ] {
            #expect(feed.snapshot(for: other).plan == nil)
        }
        #expect(turn.morphID == "turn-card-start")
        #expect(ChatActivityDock.planLabel(progress, compact: false) == "Step 3 of 4")
        #expect(ChatActivityDock.planLabel(progress, compact: true) == "2/4")
    }

    @Test func dockFitsWithAndWithoutInspector() throws {
        let feed = ChatDockFeed()
        let theme = ThemeTokens(mode: .dark)
        let edits = (1...3).map { n in
            ChatRunEvent(seq: n, type: "tool_call", at: "2026-12-13T00:00:01Z", payload: [
                "id": .string("edit-\(n)"), "tool": .string("Write"),
                "input": .object(["file_path": .string("/w/player\(n).swift"), "content": .string("let rate = 1")]),
            ])
        }
        feed.latest = .init(turn: turn, scene: .tests, tint: .green, title: "Running playback tests",
                            duration: "1m 24s", plan: progress, diff: .fold(events: edits))
        for width: CGFloat in [332, 584, 768] {
            let host = NSHostingView(rootView: ChatActivityDock(
                feed: feed, turn: turn, stopping: false, settling: false, onStop: {}, onChanges: { _ in }, onInspect: {}
            )
            .frame(width: width)
            .environment(\.vesperTheme, theme)
            .environment(\.colorScheme, .dark))
            #expect(host.fittingSize.width == width)
            #expect(host.fittingSize.height == 97)
            let window = NSWindow(contentRect: NSRect(origin: .zero, size: host.fittingSize),
                                  styleMask: [.borderless], backing: .buffered, defer: false)
            window.contentView = host
            host.layoutSubtreeIfNeeded()
            RunLoop.main.run(until: Date().addingTimeInterval(0.1))
            let rep = try #require(host.bitmapImageRepForCachingDisplay(in: host.bounds))
            host.cacheDisplay(in: host.bounds, to: rep)
            if let dir = ProcessInfo.processInfo.environment["VESPER_UI_SNAPSHOT_DIR"], !dir.isEmpty {
                let url = URL(fileURLWithPath: dir, isDirectory: true)
                try FileManager.default.createDirectory(at: url, withIntermediateDirectories: true)
                let png = try #require(rep.representation(using: .png, properties: [:]))
                try png.write(to: url.appendingPathComponent("chat-dock-\(Int(width)).png"))
            }
        }
    }
}
