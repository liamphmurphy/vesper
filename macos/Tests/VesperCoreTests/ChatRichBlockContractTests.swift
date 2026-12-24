import XCTest
@testable import VesperCore

/// What every rich block kind shares: how its fence is recognized, streamed and announced, and how a
/// bad spec degrades. Each group's own parsing is tested in its group's test file.
final class ChatRichBlockContractTests: XCTestCase {
    func testEveryKindClassifiesFromItsFenceTagOnly() {
        for kind in ChatRichBlockKind.allCases {
            XCTAssertEqual(ccChatRichBlockClassify(info: kind.rawValue), kind)
            XCTAssertEqual(ccChatRichBlockClassify(info: "  \(kind.rawValue.uppercased()) title=x"), kind)
        }
        XCTAssertEqual(ccChatRichBlockClassify(info: "hero"), .briefing)
        XCTAssertEqual(ccChatRichBlockClassify(info: "  HERO "), .briefing)
        // Tags people already use for plain code stay code.
        for tag in ["item", "log", "spell", "bash", "go", "", "runner"] {
            XCTAssertNil(ccChatRichBlockClassify(info: tag), tag)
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
        guard case .richBlock(let block, _, _) = segments[0], case .briefing(let spec) = block else {
            return XCTFail("expected briefing rich block, got \(segments[0])")
        }
        XCTAssertEqual(spec.items.count, 1)
        XCTAssertEqual(spec.items[0].headline, "Lead story")
        XCTAssertEqual(spec.items[0].sourceLabel(), "example.com")
        XCTAssertTrue(block.markdownFallback.contains("Lead story"))
    }

    func testEveryKindStreamsAsAPlaceholderAndAnnouncesItself() {
        for kind in ChatRichBlockKind.allCases {
            let tag = kind.rawValue
            XCTAssertEqual(rbStreamingPlaceholderLabel(kind: tag), kind.placeholderLabel)
            XCTAssertFalse(kind.placeholderLabel.hasPrefix("Preparing \(tag)"), "\(tag) needs its own placeholder")

            let streaming = rbStreamingPrepareForDisplay(raw: "Intro\n\n```\(tag)\n{\"title\":")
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
}
