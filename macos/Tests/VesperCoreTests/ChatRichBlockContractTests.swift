import XCTest
@testable import VesperCore

/// What every rich block kind shares: how its fence is recognized, streamed and announced, and how a
/// bad spec degrades. Each group's own parsing is tested in its group's test file.
final class ChatRichBlockContractTests: XCTestCase {
    func testEveryKindClassifiesFromItsFenceTagOnly() {
        for kind in ChatRichBlockKind.allCases {
            XCTAssertEqual(ChatRichBlockKind.classify(info: kind.rawValue), kind)
            XCTAssertEqual(ChatRichBlockKind.classify(info: "  \(kind.rawValue.uppercased()) title=x"), kind)
        }
        XCTAssertEqual(ChatRichBlockKind.classify(info: "hero"), .briefing)
        XCTAssertEqual(ChatRichBlockKind.classify(info: "  HERO "), .briefing)
        // Tags people already use for plain code stay code.
        for tag in ["item", "log", "spell", "bash", "go", "", "runner"] {
            XCTAssertNil(ChatRichBlockKind.classify(info: tag), tag)
        }
    }

    func testHeroAliasParsesIntoBriefingSegment() throws {
        let body = """
        ```hero
        {"headline":"Lead story","summary":"Brief recap.","url":"https://example.com/lead"}
        ```
        """
        let segments = ChatTranscriptLogic.parseSegments(body)
        XCTAssertEqual(segments.count, 1)
        guard case .richBlock(.briefing(let spec), _, _) = segments[0] else {
            return XCTFail("expected briefing rich block, got \(segments[0])")
        }
        XCTAssertEqual(spec.items.count, 1)
        XCTAssertEqual(spec.items[0].headline, "Lead story")
        XCTAssertEqual(spec.items[0].sourceLabel, "example.com")
        XCTAssertTrue(spec.markdownFallback.contains("Lead story"))
    }

    func testEveryKindStreamsAsAPlaceholderAndAnnouncesItself() {
        for kind in ChatRichBlockKind.allCases {
            let tag = kind.rawValue
            XCTAssertTrue(ChatStreamingMarkdownLogic.richFenceLanguages.contains(tag), tag)
            XCTAssertEqual(ChatStreamingMarkdownLogic.placeholderLabel(for: tag), kind.placeholderLabel)
            XCTAssertFalse(kind.placeholderLabel.hasPrefix("Preparing \(tag)"), "\(tag) needs its own placeholder")

            let streaming = ChatStreamingMarkdownLogic.prepareForDisplay("Intro\n\n```\(tag)\n{\"title\":")
            XCTAssertEqual(streaming.pendingRichBlockKind, tag)
            XCTAssertEqual(streaming.markdown, "Intro")

            let status = ChatTurnActivity.statusOf(tool: "reply_block", input: .object(["kind": .string(tag)]))
            XCTAssertEqual(status, kind.status, tag)
            XCTAssertNotEqual(status.sceneKind, .thinking, "\(tag) needs its own status")
        }
    }

    func testABlockThatFailsToParseShowsAsInvalidWithItsSource() {
        let segments = ChatTranscriptLogic.parseSegments("Before\n\n```estimate\nnot json at all\n```\n\nAfter")
        XCTAssertEqual(segments.count, 3)
        guard case .invalidBlock(let kind, let error, let source) = segments[1] else {
            return XCTFail("expected an invalid block, got \(segments[1])")
        }
        XCTAssertEqual(kind, "estimate")
        XCTAssertFalse(error.isEmpty)
        XCTAssertEqual(source, "not json at all")
        guard case .markdown(let after) = segments[2] else { return XCTFail("expected markdown after") }
        XCTAssertTrue(after.contains("After"))
    }

    func testRichBlockFencesInsideAnotherFenceStayCode() {
        let body = "````markdown\n```estimate\n{}\n```\n````"
        let segments = ChatTranscriptLogic.parseSegments(body)
        XCTAssertEqual(segments.count, 1)
        guard case .markdown = segments[0] else { return XCTFail("expected markdown, got \(segments[0])") }
    }

    func testJSONHelpersReadLooseNumbersAndSkipBlanks() throws {
        let obj = try ChatRichBlockJSON.object(#"{"a":"  ","b":" x ","n":"4.5","i":3.0,"s":["", "y", 2],"o":[{"k":1}, 2]}"#, kind: .gauge).get()
        XCTAssertNil(ChatRichBlockJSON.string(obj, "a"))
        XCTAssertEqual(ChatRichBlockJSON.string(obj, "a", "b"), "x")
        XCTAssertEqual(ChatRichBlockJSON.number(obj, "n"), 4.5)
        XCTAssertEqual(ChatRichBlockJSON.int(obj, "i"), 3)
        XCTAssertEqual(ChatRichBlockJSON.strings(obj, "s"), ["y"])
        XCTAssertEqual(ChatRichBlockJSON.objects(obj, "o").count, 1)

        guard case .failure(let notObject) = ChatRichBlockJSON.object("[1]", kind: .gauge) else { return XCTFail() }
        XCTAssertTrue(notObject.message.contains("JSON object"))
        guard case .failure(let empty) = ChatRichBlockJSON.object("  ", kind: .gauge) else { return XCTFail() }
        XCTAssertTrue(empty.message.contains("empty"))
    }

    func testKnowledgePathsFollowTheServersRules() {
        XCTAssertEqual(ChatRichBlockKnowledgePath.segment("Adopt C# for [[links]] | now^"), "Adopt C for links now")
        XCTAssertEqual(ChatRichBlockKnowledgePath.segment("a/b\\c\tnote.md"), "a b c note")
        XCTAssertEqual(ChatRichBlockKnowledgePath.segment("  ..  "), "Untitled")
        XCTAssertEqual(ChatRichBlockKnowledgePath.path(explicit: nil, defaultFolder: "Decisions", name: "Use C#"), "Decisions/Use C")
        // A trailing slash names a folder; otherwise the path names the page.
        XCTAssertEqual(ChatRichBlockKnowledgePath.path(explicit: "Umbra/NPCs/", defaultFolder: "NPCs", name: "Wight"), "Umbra/NPCs/Wight")
        XCTAssertEqual(ChatRichBlockKnowledgePath.path(explicit: "Umbra/The #1 Wight", defaultFolder: "NPCs", name: "Wight"), "Umbra/The 1 Wight")
        XCTAssertEqual(ChatRichBlockKnowledgePath.path(explicit: "  ", defaultFolder: "Items", name: ""), "Items/Untitled")
        let deep = (1...12).map { "f\($0)" }.joined(separator: "/")
        XCTAssertEqual(ChatRichBlockKnowledgePath.path(explicit: deep, defaultFolder: "x", name: "y").split(separator: "/").count, 9)
        XCTAssertEqual(ChatRichBlockKnowledgePath.candidate("Decisions/X", attempt: 1), "Decisions/X")
        XCTAssertEqual(ChatRichBlockKnowledgePath.candidate("Decisions/X", attempt: 3), "Decisions/X 3")
    }

    func testOnlyATakenPathIsRetried() {
        let taken = APIError.http(status: 400, message: "path: a page called \"Decisions/X\" already exists; use mode replace or append")
        XCTAssertTrue(ChatRichBlockKnowledgePath.isPathTaken(taken))
        XCTAssertFalse(ChatRichBlockKnowledgePath.isPathTaken(APIError.http(status: 400, message: "path can't contain [ ] # | or ^")))
        XCTAssertFalse(ChatRichBlockKnowledgePath.isPathTaken(APIError.timeout))
    }
}
