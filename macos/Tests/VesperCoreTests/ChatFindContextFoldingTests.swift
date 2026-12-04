import XCTest
@testable import VesperCore

final class ChatFindContextFoldingTests: XCTestCase {
    func testContextMeterFormattingAndTones() {
        XCTAssertEqual(ChatContextMeterLogic.formatTokens(0), "0")
        XCTAssertEqual(ChatContextMeterLogic.formatTokens(950), "950")
        XCTAssertEqual(ChatContextMeterLogic.formatTokens(12_500), "12.5k")
        XCTAssertEqual(ChatContextMeterLogic.formatTokens(42_000), "42k")
        XCTAssertEqual(ChatContextMeterLogic.formatTokens(50_000), "50k")
        XCTAssertEqual(ChatContextMeterLogic.formatTokens(160_000), "160k")
        XCTAssertEqual(ChatContextMeterLogic.formatTokens(250_000), "250k")
        XCTAssertEqual(ChatContextMeterLogic.formatTokens(500_000), "500k")
        XCTAssertEqual(ChatContextMeterLogic.formatTokens(999_500), "1M")
        XCTAssertEqual(ChatContextMeterLogic.formatTokens(1_000_000), "1M")
        XCTAssertEqual(ChatContextMeterLogic.formatTokens(1_500_000), "1.5M")

        let low = ChatContextMeterLogic.state(contextTokens: 40_000, effectiveLimit: 160_000)
        XCTAssertEqual(low.tone, .neutral)
        XCTAssertEqual(low.label, "40k / 160k")

        let millionCap = ChatContextMeterLogic.state(contextTokens: 250_000, effectiveLimit: 1_000_000)
        XCTAssertEqual(millionCap.tone, .neutral)
        XCTAssertEqual(millionCap.label, "250k / 1M")
        XCTAssertEqual(millionCap.ratio, 0.25, accuracy: 0.0001)

        let warn = ChatContextMeterLogic.state(contextTokens: 128_000, effectiveLimit: 160_000)
        XCTAssertEqual(warn.tone, .warning)

        let danger = ChatContextMeterLogic.state(contextTokens: 150_000, effectiveLimit: 160_000)
        XCTAssertEqual(danger.tone, .danger)

        let disabled = ChatContextMeterLogic.state(contextTokens: 25_000, effectiveLimit: 0)
        XCTAssertEqual(disabled.tone, .neutral)
        XCTAssertEqual(disabled.label, "25k tok")
    }

    func testAutoRolloverPresetsAndSliderBounds() {
        XCTAssertEqual(ChatContextMeterLogic.minAutoRolloverTokens, 50_000)
        XCTAssertEqual(ChatContextMeterLogic.maxAutoRolloverTokens, 1_000_000)
        XCTAssertEqual(
            ChatContextMeterLogic.tokenPresets.map(\.value),
            [50_000, 100_000, 250_000, 500_000, 1_000_000]
        )
        XCTAssertEqual(
            ChatContextMeterLogic.tokenPresets.map(\.label),
            ["50k", "100k", "250k", "500k", "1M"]
        )
        XCTAssertEqual(ChatContextMeterLogic.modePresets.map(\.value), [nil, 0])
        XCTAssertEqual(ChatContextMeterLogic.defaultPresetLabel(effectiveDefault: nil), "Default (160k)")
        XCTAssertEqual(ChatContextMeterLogic.defaultPresetLabel(effectiveDefault: 500_000), "Default (500k)")
        XCTAssertEqual(ChatContextMeterLogic.defaultPresetLabel(effectiveDefault: 1_000_000), "Default (1M)")
        XCTAssertEqual(ChatContextMeterLogic.defaultPresetLabel(effectiveDefault: 0), "Default (Off)")
        XCTAssertEqual(
            ChatContextMeterLogic.modePresets(effectiveDefault: 500_000).map(\.label),
            ["Default (500k)", "Off"]
        )
        XCTAssertTrue(SettingsRouteResolver.matchesPane(.workspace, title: "Workspace", query: "compaction"))
        XCTAssertTrue(SettingsRouteResolver.matchesPane(.workspace, title: "Workspace", query: "context window"))

        XCTAssertEqual(ChatContextMeterLogic.clampedSliderTokens(10_000), 50_000)
        XCTAssertEqual(ChatContextMeterLogic.clampedSliderTokens(50_000), 50_000)
        XCTAssertEqual(ChatContextMeterLogic.clampedSliderTokens(124_000), 120_000)
        XCTAssertEqual(ChatContextMeterLogic.clampedSliderTokens(126_000), 130_000)
        XCTAssertEqual(ChatContextMeterLogic.clampedSliderTokens(500_000), 500_000)
        XCTAssertEqual(ChatContextMeterLogic.clampedSliderTokens(1_000_000), 1_000_000)
        XCTAssertEqual(ChatContextMeterLogic.clampedSliderTokens(2_000_000), 1_000_000)

        XCTAssertEqual(
            ChatContextMeterLogic.initialSliderTokens(autoRolloverTokens: 500_000, effectiveLimit: 500_000),
            500_000
        )
        XCTAssertEqual(
            ChatContextMeterLogic.initialSliderTokens(autoRolloverTokens: nil, effectiveLimit: 250_000),
            250_000
        )
        XCTAssertEqual(
            ChatContextMeterLogic.initialSliderTokens(autoRolloverTokens: 0, effectiveLimit: 0),
            ChatContextMeterLogic.defaultAutoRolloverTokens
        )
    }

    func testReplyFoldingThresholdsAndPreview() {
        XCTAssertFalse(ChatReplyFoldingLogic.isFoldableReply("Short message"))
        XCTAssertTrue(ChatReplyFoldingLogic.isFoldableReply(String(repeating: "x", count: 2400)))
        let manyLines = (0..<45).map { "Line \($0)" }.joined(separator: "\n")
        XCTAssertTrue(ChatReplyFoldingLogic.isFoldableReply(manyLines))

        let preview = ChatReplyFoldingLogic.collapsedPreview("A\nB\nC\nD\nE\nF", maxLines: 3)
        XCTAssertEqual(preview, "A\nB\nC")
    }

    func testContextBreakdownSumsToTotalAndOmitsMemoryInTemporaryChat() {
        let normal = ChatContextMeterLogic.breakdown(
            contextTokens: 20_000,
            messages: [],
            hasSpace: true,
            hasPersona: true,
            isTemporary: false
        )
        XCTAssertEqual(normal.reduce(0) { $0 + $1.tokens }, 20_000)
        XCTAssertTrue(normal.contains { $0.category == .memory })
        XCTAssertTrue(normal.contains { $0.category == .spaceKnowledge })

        let temp = ChatContextMeterLogic.breakdown(
            contextTokens: 10_000,
            messages: [],
            hasSpace: false,
            hasPersona: true,
            isTemporary: true
        )
        XCTAssertEqual(temp.reduce(0) { $0 + $1.tokens }, 10_000)
        XCTAssertFalse(temp.contains { $0.category == .memory })
    }

    func testMemoryDiffExtractionParsesSaveUpdateAndForgetEvents() {
        let events: [ChatRunEvent] = [
            ChatRunEvent(seq: 1, type: "tool_call", at: "2026-11-27T10:00:01Z", payload: [
                "id": .string("c1"),
                "tool": .string("mcp__vesper__save_memory"),
                "input": .object(["title": .string("Prefers Go"), "summary": .string("Strong Go preference"), "type": .string("preference")]),
            ]),
            ChatRunEvent(seq: 2, type: "tool_result", at: "2026-11-27T10:00:02Z", payload: [
                "id": .string("c1"),
                "output": .string("{\"id\":\"mem-1\",\"action\":\"created\",\"about\":\"person\",\"title\":\"Prefers Go\"}"),
            ]),
            ChatRunEvent(seq: 3, type: "tool_call", at: "2026-11-27T10:00:03Z", payload: [
                "id": .string("c2"),
                "tool": .string("mcp_vesper_forget_memory"),
                "input": .object(["id": .string("mem-2")]),
            ]),
            ChatRunEvent(seq: 4, type: "tool_result", at: "2026-11-27T10:00:04Z", payload: [
                "id": .string("c2"),
                "output": .string("{\"forgotten\":\"mem-2\",\"title\":\"Old habit\"}"),
            ]),
            ChatRunEvent(seq: 5, type: "tool_call", at: "2026-11-27T10:00:05Z", payload: [
                "id": .string("c3"),
                "tool": .string("mcp_lazyagents_update_memory"),
                "input": .object(["id": .string("mem-3"), "title": .string("Legacy event"), "summary": .string("Still parsed")]),
            ]),
            ChatRunEvent(seq: 6, type: "tool_result", at: "2026-11-27T10:00:06Z", payload: [
                "id": .string("c3"),
                "output": .string("{\"id\":\"mem-3\",\"action\":\"updated\",\"about\":\"person\",\"title\":\"Legacy event\"}"),
            ]),
        ]

        let turn = ChatTurnActivity.finishedTurn(events: events, outcome: .done)
        XCTAssertEqual(turn.memoryDiffs.count, 3)
        XCTAssertEqual(turn.memoryDiffs[0].action, .created)
        XCTAssertEqual(turn.memoryDiffs[0].memoryId, "mem-1")
        XCTAssertEqual(turn.memoryDiffs[0].title, "Prefers Go")
        XCTAssertEqual(turn.memoryDiffs[1].action, .forgotten)
        XCTAssertEqual(turn.memoryDiffs[1].memoryId, "mem-2")
        XCTAssertEqual(turn.memoryDiffs[1].title, "Old habit")
    }
}
