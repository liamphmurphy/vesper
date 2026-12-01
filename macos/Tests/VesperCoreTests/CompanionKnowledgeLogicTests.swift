import XCTest
@testable import VesperCore

final class CompanionKnowledgeLogicTests: XCTestCase {
    private typealias Logic = CompanionKnowledgeLogic

    private func row(_ id: String, title: String? = nil, path: String, updatedAt: String = "2026-12-01T10:00:00Z") -> KnowledgePageRow {
        KnowledgePageRow(id: id, title: title ?? id, path: path, updatedAt: updatedAt)
    }

    private func libraryItem(_ id: String, contentType: String = "image/png", title: String = "T", url: String? = nil) -> API.LibraryItem {
        API.LibraryItem(
            contentType: contentType, createdAt: "2026-11-07T12:00:00Z", filename: "\(id).bin", id: id, kind: .image,
            sizeBytes: 1, title: title, url: url)
    }

    // MARK: Pages

    func testInboxCapturesAreOnlyPagesFiledUnderInboxNewestFirst() {
        let rows = [
            row("a", path: "Inbox/Idea a1b2c3d4", updatedAt: "2026-12-01T09:00:00Z"),
            row("b", path: "Projects/Inbox/Not a capture"),
            row("c", path: "Inbox/Later 99999999", updatedAt: "2026-12-01T11:00:00Z"),
            row("d", path: "Inboxes"),
        ]
        XCTAssertEqual(Logic.Pages.inboxCaptures(rows).map(\.id), ["c", "a"])
    }

    func testRecentLeavesOutCapturesAndKeepsTheNewest() {
        let rows = [
            row("old", path: "Notes/Old", updatedAt: "2026-11-01T09:00:00Z"),
            row("capture", path: "Inbox/New 1", updatedAt: "2026-12-01T12:00:00Z"),
            row("new", path: "Notes/New", updatedAt: "2026-12-01T09:00:00.5Z"),
            row("mid", path: "Mid", updatedAt: "2026-11-20T09:00:00Z"),
        ]
        XCTAssertEqual(Logic.Pages.recent(rows, limit: 2).map(\.id), ["new", "mid"])
    }

    func testFileTargetsListEveryFolderButTheInbox() {
        let rows = [
            row("a", path: "Inbox/Idea 1"),
            row("b", path: "Projects/Vesper/Plan"),
            row("c", path: "Areas/Health"),
            row("d", path: "Top level page"),
        ]
        XCTAssertEqual(Logic.Pages.fileTargets(rows), ["Areas", "Projects", "Projects/Vesper"])
    }

    func testFileFolderNormalizesAndRefusesTheInbox() {
        XCTAssertEqual(Logic.Pages.fileFolder(" /Projects//Vesper/ "), "Projects/Vesper")
        XCTAssertNil(Logic.Pages.fileFolder("Inbox"))
        XCTAssertNil(Logic.Pages.fileFolder("Inbox/Sub"))
        XCTAssertNil(Logic.Pages.fileFolder("   "))
    }

    func testDailyNoteDateUsesThePhonesTimeZoneNotUTC() {
        let lateEvening = APIDate.parse("2026-12-02T04:30:00Z")!
        XCTAssertEqual(Logic.Pages.dailyNoteDate(now: lateEvening, timeZone: TimeZone(identifier: "America/Los_Angeles")!), "2026-12-01")
        XCTAssertEqual(Logic.Pages.dailyNoteDate(now: lateEvening, timeZone: TimeZone(identifier: "UTC")!), "2026-12-02")
    }

    func testPropertiesAreListedReadablyWithoutTagsOrBookkeeping() {
        let props: [String: JSONValue] = [
            "tags": .array([.string("a")]),
            "zettel_id": .string("x"),
            "type": .string("fleeting"),
            "aliases": .array([.string("One"), .string("Two")]),
            "rating": .double(4),
            "done": .bool(true),
            "empty": .string("  "),
        ]
        let listed = Logic.Pages.properties(props)
        XCTAssertEqual(listed.map(\.key), ["aliases", "done", "rating", "type"])
        XCTAssertEqual(listed.map(\.value), ["One, Two", "Yes", "4", "fleeting"])
    }

    // MARK: Reader

    func testImageEmbedLinesBecomeImageBlocksOutsideCodeFences() {
        let embeds = [
            KnowledgeEmbed(ref: "![[photo.png]]", kind: "file", title: "photo.png", url: "/api/v1/knowledge/assets/1", contentType: "image/png", available: true),
            KnowledgeEmbed(ref: "![[chart.svg]]", kind: "file", url: "/api/v1/knowledge/assets/2", contentType: "image/svg+xml", available: true),
            KnowledgeEmbed(ref: "![[Other Page]]", kind: "page", available: true),
        ]
        let body = "Intro\n![[photo.png]]\n```\n![[photo.png]]\n```\n![[chart.svg]]\n![[Other Page]]"
        let blocks = Logic.Reader.blocks(body, embeds: embeds)
        XCTAssertEqual(blocks, [
            .markdown("Intro"),
            .image(path: "/api/v1/knowledge/assets/1", title: "photo.png"),
            .markdown("```\n![[photo.png]]\n```\n![[chart.svg]]\n![[Other Page]]"),
        ])
    }

    // MARK: Wikilinks

    func testWikilinksBecomeTappableLinksThatCarryTheirTarget() throws {
        let out = Logic.Wikilinks.linkified("See [[Projects/Plan|the plan]] and ![[Daily 2026]].")
        XCTAssertEqual(out, "See [the plan](vesper-wikilink:Projects%2FPlan) and [Daily 2026](vesper-wikilink:Daily%202026).")
        let url = try XCTUnwrap(URL(string: "vesper-wikilink:Projects%2FPlan"))
        XCTAssertEqual(Logic.Wikilinks.target(from: url), "Projects/Plan")
        XCTAssertNil(Logic.Wikilinks.target(from: URL(string: "https://example.com")!))
    }

    func testWikilinksInCodeAreLeftAlone() {
        let body = "Use `[[Page]]` here\n```\n[[Page]]\n```\n[[Page]]"
        XCTAssertEqual(
            Logic.Wikilinks.linkified(body),
            "Use `[[Page]]` here\n```\n[[Page]]\n```\n[Page](vesper-wikilink:Page)"
        )
    }

    func testWikilinkLabelsEscapeMarkdown() {
        XCTAssertEqual(Logic.Wikilinks.linkified("[[A_b*c]]"), "[A\\_b\\*c](vesper-wikilink:A%5Fb%2Ac)")
    }

    func testResolvePrefersPathThenShortestSuffixThenTitle() {
        let rows = [
            row("title", title: "Plan", path: "Archive/Old plan"),
            row("deep", path: "Work/Projects/Plan"),
            row("shallow", path: "Projects/Plan"),
            row("exact", path: "Plan"),
        ]
        XCTAssertEqual(Logic.Wikilinks.resolve("plan", in: rows)?.id, "exact")
        XCTAssertEqual(Logic.Wikilinks.resolve("Projects/Plan#Goals", in: Array(rows.dropLast()))?.id, "shallow")
        XCTAssertEqual(Logic.Wikilinks.resolve("Plan.md", in: Array(rows.prefix(1)))?.id, "title")
        XCTAssertNil(Logic.Wikilinks.resolve("Missing", in: rows))
        XCTAssertNil(Logic.Wikilinks.resolve("#Heading only", in: rows))
    }

    // MARK: Editing

    func testSaveResultTellsSavedFromSuggestedFromNotApplied() {
        var page = KnowledgePage(id: "p", title: "P", bodyMd: "New text\n")
        XCTAssertEqual(Logic.Editing.result(sentBody: "New text", page: page), .saved)
        page.bodyMd = "Old text"
        XCTAssertEqual(Logic.Editing.result(sentBody: "New text", page: page), .notApplied)
        page.reviews = [KnowledgeReview(id: "v2", state: "suggested")]
        XCTAssertEqual(Logic.Editing.result(sentBody: "New text", page: page), .suggested)
    }

    func testSaveFailuresExplainConflictsAndPausedPages() {
        let stale = APIError.http(status: 409, message: "this page changed since you opened it; reload to see the latest version")
        XCTAssertTrue(Logic.Editing.isConflict(stale))
        XCTAssertTrue(Logic.Editing.failureMessage(stale).contains("changed since you opened it"))

        let paused = APIError.http(status: 409, message: "persona edits are paused on this page")
        XCTAssertFalse(Logic.Editing.isConflict(paused))
        XCTAssertTrue(Logic.Editing.failureMessage(paused).contains("paused"))

        XCTAssertEqual(Logic.Editing.failureMessage(APIError.unreachable), APIError.unreachable.userMessage)
    }

    // MARK: Cards

    func testDeckFilterAndDueCounts() {
        let stats = RetentionStats(dueNow: 5, decks: [
            RetentionDeckSummary(name: "Spanish", total: 10, due: 3),
            RetentionDeckSummary(name: "empty", total: 0),
            RetentionDeckSummary(name: "Go", total: 4, due: 2),
        ])
        XCTAssertEqual(Logic.Cards.decks(stats).map(\.name), ["Go", "Spanish"])
        XCTAssertEqual(Logic.Cards.dueCount(stats, deck: nil), 5)
        XCTAssertEqual(Logic.Cards.dueCount(stats, deck: "Spanish"), 3)
        XCTAssertEqual(Logic.Cards.dueCount(stats, deck: "Gone"), 0)
    }

    func testReviewAdvancesTheQueueAndCounts() {
        let queue = ["a", "b", "c"].map { RetentionQueueItem(card: RetentionCard(id: $0, deck: "Go")) }
        XCTAssertEqual(Logic.Cards.afterReview(queue, cardId: "b").map(\.card.id), ["a", "c"])
        XCTAssertEqual(Logic.Cards.afterReview(queue, cardId: "zzz").map(\.card.id), ["a", "b", "c"])

        let stats = RetentionStats(dueNow: 1, reviewedToday: 2, decks: [RetentionDeckSummary(name: "Go", total: 3, due: 1)])
        let after = Logic.Cards.statsAfterReview(stats, deck: "Go")
        XCTAssertEqual(after.dueNow, 0)
        XCTAssertEqual(after.reviewedToday, 3)
        XCTAssertEqual(after.decks.first?.due, 0)
        XCTAssertEqual(Logic.Cards.statsAfterReview(after, deck: "Go").dueNow, 0)
    }

    func testReviewDurationIsCapped() {
        let shown = Date(timeIntervalSince1970: 1000)
        XCTAssertEqual(Logic.Cards.durationMs(shownAt: shown, ratedAt: shown.addingTimeInterval(2.5)), 2500)
        XCTAssertEqual(Logic.Cards.durationMs(shownAt: shown, ratedAt: shown.addingTimeInterval(3600)), 300_000)
        XCTAssertEqual(Logic.Cards.durationMs(shownAt: shown, ratedAt: shown.addingTimeInterval(-5)), 0)
    }

    // MARK: Library

    func testLibraryFilterKinds() {
        XCTAssertNil(Logic.Library.Filter.all.kind)
        XCTAssertEqual(Logic.Library.Filter.links.kind, .link)
        XCTAssertEqual(Set(Logic.Library.Filter.allCases.compactMap(\.kind)), Set(API.LibraryItemKind.allKnown))
    }

    func testMergedPagesDropDuplicates() {
        let merged = Logic.Library.merged([libraryItem("a"), libraryItem("b")], [libraryItem("b"), libraryItem("c")])
        XCTAssertEqual(merged.map(\.id), ["a", "b", "c"])
    }

    func testSearchMatchesTitleFilenameOrSite() {
        let items = [libraryItem("a", title: "Café plans"), libraryItem("b", title: "Other")]
        XCTAssertEqual(Logic.Library.matching(items, search: "cafe").map(\.id), ["a"])
        XCTAssertEqual(Logic.Library.matching(items, search: "b.bin").map(\.id), ["b"])
        XCTAssertEqual(Logic.Library.matching(items, search: " ").count, 2)
    }

    func testOnlyRasterImagesOpenInTheImageViewerAndOnlyWebLinksOpen() {
        XCTAssertTrue(Logic.Library.opensAsImage(libraryItem("a", contentType: "image/jpeg")))
        XCTAssertFalse(Logic.Library.opensAsImage(libraryItem("b", contentType: "image/svg+xml")))
        XCTAssertFalse(Logic.Library.opensAsImage(libraryItem("c", contentType: "application/pdf")))
        XCTAssertEqual(Logic.Library.linkURL(libraryItem("d", url: "https://example.com/x"))?.host, "example.com")
        XCTAssertNil(Logic.Library.linkURL(libraryItem("e", url: "javascript:alert(1)")))
        XCTAssertNil(Logic.Library.linkURL(libraryItem("f")))
    }
}
