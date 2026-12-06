import XCTest
@testable import VesperCore

final class KnowledgeInboxLogicTests: XCTestCase {
    func testIsInboxPageMatchesTopLevelInboxFolderOnly() {
        XCTAssertTrue(KnowledgeInboxLogic.isInboxPage(path: "Inbox/Quick thought"))
        XCTAssertTrue(KnowledgeInboxLogic.isInboxPage(path: "/inbox/Nested/Capture"))
        XCTAssertFalse(KnowledgeInboxLogic.isInboxPage(path: "Inbox"))
        XCTAssertFalse(KnowledgeInboxLogic.isInboxPage(path: "Campaign/Inbox/Note"))
        XCTAssertFalse(KnowledgeInboxLogic.isInboxPage(path: "Daily/2026-12-06"))
        XCTAssertFalse(KnowledgeInboxLogic.isInboxPage(path: nil))
    }

    func testSanitizedFolderTrimsWhitespaceAndSlashes() {
        XCTAssertEqual(KnowledgeInboxLogic.sanitizedFolder(" /Campaign/NPCs/ "), "Campaign/NPCs")
        XCTAssertEqual(KnowledgeInboxLogic.sanitizedFolder("///"), "")
    }
}
