import XCTest
@testable import VesperCore

final class CompanionChatCardsTests: XCTestCase {
    func testMediaKindPrefersContentTypeThenExtension() {
        XCTAssertEqual(CompanionChatCardsLogic.mediaKind(contentType: "image/png", filename: "a.pdf"), .image)
        XCTAssertEqual(CompanionChatCardsLogic.mediaKind(contentType: "audio/mpeg", filename: "x"), .audio)
        XCTAssertEqual(CompanionChatCardsLogic.mediaKind(contentType: "video/mp4; codecs=avc1", filename: "x"), .video)
        XCTAssertEqual(CompanionChatCardsLogic.mediaKind(contentType: "application/pdf", filename: "x"), .pdf)
        XCTAssertEqual(CompanionChatCardsLogic.mediaKind(contentType: "application/octet-stream", filename: "Talk.M4A"), .audio)
        XCTAssertEqual(CompanionChatCardsLogic.mediaKind(contentType: "application/octet-stream", filename: "clip.mov"), .video)
        XCTAssertEqual(CompanionChatCardsLogic.mediaKind(contentType: "", filename: "paper.pdf"), .pdf)
        XCTAssertEqual(CompanionChatCardsLogic.mediaKind(contentType: "text/csv", filename: "data.csv"), .other)
    }

    func testLocalFilenameStripsSeparatorsAndKeepsAnExtension() {
        XCTAssertEqual(
            CompanionChatCardsLogic.localFilename("../../etc/passwd", fallbackStem: "a1", contentType: "application/x-unknown"),
            "_.._etc_passwd"
        )
        XCTAssertEqual(CompanionChatCardsLogic.localFilename("report.pdf", fallbackStem: "a1", contentType: "application/pdf"), "report.pdf")
        XCTAssertEqual(CompanionChatCardsLogic.localFilename("  ", fallbackStem: "a1", contentType: "audio/mpeg"), "a1.mp3")
        XCTAssertEqual(CompanionChatCardsLogic.localFilename("notes", fallbackStem: "a1", contentType: "application/x-unknown"), "notes")
        XCTAssertEqual(CompanionChatCardsLogic.localFilename(".hidden", fallbackStem: "a1", contentType: "video/mp4"), "hidden.mp4")
    }

    func testMediaInProgressStates() {
        XCTAssertTrue(CompanionChatCardsLogic.isMediaInProgress("running"))
        XCTAssertTrue(CompanionChatCardsLogic.isMediaInProgress("pending"))
        XCTAssertFalse(CompanionChatCardsLogic.isMediaInProgress("done"))
        XCTAssertFalse(CompanionChatCardsLogic.isMediaInProgress("failed"))
    }

    func testMediaRefreshDuePollsFasterWhileInProgress() {
        let now = Date(timeIntervalSince1970: 1_000)
        XCTAssertTrue(CompanionChatCardsLogic.mediaRefreshDue(lastLoaded: nil, now: now, anyInProgress: false))
        let recent = now.addingTimeInterval(-4)
        XCTAssertFalse(CompanionChatCardsLogic.mediaRefreshDue(lastLoaded: recent, now: now, anyInProgress: false))
        XCTAssertTrue(CompanionChatCardsLogic.mediaRefreshDue(lastLoaded: recent, now: now, anyInProgress: true))
        XCTAssertTrue(CompanionChatCardsLogic.mediaRefreshDue(lastLoaded: now.addingTimeInterval(-9), now: now, anyInProgress: false))
    }

    func testEntityDestinationReadsHrefThenKind() {
        XCTAssertEqual(
            CompanionChatCardsLogic.destination(kind: "section", id: "s1", href: "/knowledge/p1#intro"),
            .knowledgePage(id: "p1")
        )
        XCTAssertEqual(CompanionChatCardsLogic.destination(kind: "artifact", id: "a1", href: "/artifacts/a1"), .knowledgePage(id: "a1"))
        XCTAssertEqual(CompanionChatCardsLogic.destination(kind: "artifact", id: "a1", href: "/wiki/Team/Notes"), .knowledgePage(id: "a1"))
        XCTAssertEqual(CompanionChatCardsLogic.destination(kind: "run", id: "r1", href: nil), .run(id: "r1"))
        XCTAssertEqual(CompanionChatCardsLogic.destination(kind: "chat", id: nil, href: "/chat/c1?message=m1"), .chat(id: "c1"))
        XCTAssertNil(CompanionChatCardsLogic.destination(kind: "ticket", id: "t1", href: "/tickets/LA-1"))
        XCTAssertNil(CompanionChatCardsLogic.destination(kind: "unresolved", id: nil, href: nil))
    }
}
