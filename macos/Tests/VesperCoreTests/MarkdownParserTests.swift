import XCTest
@testable import VesperCore

/// Parser safety on inputs that crashed cmark-gfm.
final class MarkdownParserTests: XCTestCase {
    /// Regression test for GHSA-84x9-qqwv-3w4q (cmark-gfm inline footnote reference UAF / OOB read)
    /// and autolink-split footnote references.
    func testInlineFootnoteReferenceEntityAndAutolinkSplitParseSafely() {
        let entityInput = "[&#94;aaaaaaaaaaaa]"
        let entityDoc = MarkdownParser.parse(entityInput)
        XCTAssertEqual(entityDoc.blocks, [.paragraph([.text("[^aaaaaaaaaaaa]")])])
        XCTAssertTrue(entityDoc.footnotes.isEmpty)

        let splitInput = "See[^www.example.com] and visit https://example.com/a.\n\n[^www.example.com]: Resolved footnote."
        let splitDoc = MarkdownParser.parse(splitInput)
        XCTAssertEqual(splitDoc.footnotes.count, 1)
        XCTAssertEqual(splitDoc.footnotes[0].blocks, [.paragraph([.text("Resolved footnote.")])])
    }
}
