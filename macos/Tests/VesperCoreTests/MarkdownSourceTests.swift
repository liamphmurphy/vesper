import XCTest
@testable import VesperCore

/// The web's markdown link and fence helpers, with the cases from web/lib/wikilinks.test.mjs. The
/// pre-parse rewrites (wiki links, citations, ticket keys) are tested with the Rust parser
/// (rust/vesper-client/src/markdown/tests.rs) and end to end through `MarkdownParser` here.
final class MarkdownSourceTests: XCTestCase {
    func testWikiLinksRenderAsTitlesWithoutChangingTheirDestinations() {
        let ref = MarkdownSource.wikiRefs("[[Campaign/Sessions/Session 27#Summary]]")[0]
        XCTAssertEqual(MarkdownSource.defaultLabel(target: ref.target, anchor: ref.anchor, display: ref.display), "Session 27 › Summary")
        XCTAssertEqual(MarkdownSource.defaultLabel(target: ref.target, anchor: ref.anchor, display: "Recap"), "Recap")
        XCTAssertEqual(
            MarkdownParser.parse("[[Campaign/Sessions/Session 27]] `[[Campaign/Note]]`").blocks,
            [.paragraph([
                .link(url: "wikilink:Campaign%2FSessions%2FSession%2027", title: nil, [.text("Session 27")]),
                .text(" "),
                .code("[[Campaign/Note]]"),
            ])]
        )
    }

    func testWikiRefsSplitTargetAnchorAndDisplay() {
        let refs = MarkdownSource.wikiRefs("![[a/b#c|d]] and [[x\\|y]] and [[|]]")
        XCTAssertEqual(refs, [
            .init(ref: "a/b#c|d", target: "a/b", anchor: "c", display: "d", embed: true),
            .init(ref: "x|y", target: "x", anchor: "", display: "y", embed: false),
        ])
    }

    func testChatLinksKnownCitationsAndBareTicketKeysOutsideCode() {
        XCTAssertEqual(
            MarkdownParser.parse("See [1] and [9], PAY-1 but not `PAY-3`.", chat: true, citations: [1]).blocks,
            [.paragraph([
                .text("See "),
                .link(url: "cite:1", title: nil, [.text("1")]),
                .text(" and [9], "),
                .link(url: "wikilink:PAY-1", title: nil, [.text("PAY-1")]),
                .text(" but not "),
                .code("PAY-3"),
                .text("."),
            ])]
        )
    }

    func testEncodeURIComponentMatchesJavaScript() {
        XCTAssertEqual(MarkdownSource.encodeURIComponent("a b/c#d|é!*'()~"), "a%20b%2Fc%23d%7C%C3%A9!*'()~")
    }

    func testMathIsMarkedForTheParser() {
        let doc = MarkdownParser.parse("$$\nx^2\n$$\n\nCost $$a_1$$ and $5, `$$b$$` stays code.")
        XCTAssertEqual(doc.blocks, [
            .math("x^2"),
            .paragraph([.text("Cost "), .math("a_1"), .text(" and $5, "), .code("$$b$$"), .text(" stays code.")]),
        ])
    }

    func testFenceLanguagesFollowTheWeb() {
        XCTAssertEqual(MarkdownSource.language(fromFence: "TS title=x"), "typescript")
        XCTAssertEqual(MarkdownSource.language(fromFence: "bash"), "shellscript")
        XCTAssertNil(MarkdownSource.language(fromFence: "mermaid"))
        XCTAssertEqual(MarkdownSource.fenceLabel(""), "text")
        XCTAssertEqual(MarkdownSource.fenceLabel("go main.go"), "go")
    }
}
