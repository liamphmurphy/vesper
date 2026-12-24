import AppKit
import XCTest
@testable import VesperCore

/// Markdown link targets, find, link state, table column widths and parser safety.
@MainActor
final class MarkdownRendererTests: XCTestCase {
    func testChatCodeFenceParsesItsCodeBlock() {
        XCTAssertEqual(MarkdownParser.parse("```go\nfunc main() {}\n```").codeBlocks, [MarkdownCodeBlock(code: "func main() {}", language: "go")])
    }

    func testLinkTargets() {
        XCTAssertEqual(MarkdownLinkTarget(url: URL(string: "/tickets/PAY-1")!), .path("/tickets/PAY-1"))
        XCTAssertEqual(MarkdownLinkTarget(url: URL(string: "https://example.com")!), .external(URL(string: "https://example.com")!))
        XCTAssertEqual(MarkdownLinkTarget(url: URL(string: "#goals")!), .anchor("goals"))
        XCTAssertEqual(MarkdownLinkTarget(url: URL(string: "wikilink:notes%2FPlan%23Goals%7Cthe%20plan")!), .ghost(target: "notes/Plan"))
        XCTAssertNil(MarkdownLinkTarget(url: URL(string: "javascript:alert(1)")!))
    }

    func testFindRanges() {
        XCTAssertEqual(MarkdownFind.ranges(of: "ab", in: "Ab xab", caseSensitive: false), [NSRange(location: 0, length: 2), NSRange(location: 4, length: 2)])
        XCTAssertEqual(MarkdownFind.ranges(of: "ab", in: "Ab xab", caseSensitive: true), [NSRange(location: 4, length: 2)])
        XCTAssertEqual(MarkdownFind.ranges(of: "", in: "abc", caseSensitive: false), [])
    }

    func testLinkStateFromResolvedTargets() {
        XCTAssertEqual(MarkdownLinkState(API.LinkTarget(displayId: "PAY-1", href: "/tickets/PAY-1", kind: .ticket, title: "Fix it")), .resolved(href: "/tickets/PAY-1", title: "Ticket · PAY-1 · Fix it"))
        XCTAssertEqual(MarkdownLinkState(API.LinkTarget(kind: .unresolved, title: "Nope")), .unresolved)
    }

    func testTableColumnWidthsStretchNarrowAndClampOverflowingTables() {
        // Narrow tables scale proportionally to fill available width.
        let stretched = MarkdownTableLayout.columnWidths(natural: [80, 120], available: 400)
        XCTAssertEqual(stretched[0], 160, accuracy: 0.01)
        XCTAssertEqual(stretched[1], 240, accuracy: 0.01)

        // Wide overflowing tables clamp proportionally inside available width while respecting min floor.
        let clamped = MarkdownTableLayout.columnWidths(natural: [220, 260, 180, 240], available: 420, minColumnWidth: 64)
        XCTAssertEqual(clamped.reduce(0, +), 420, accuracy: 0.01)
        for w in clamped {
            XCTAssertGreaterThanOrEqual(w, 64 - 0.01)
        }
        XCTAssertGreaterThan(clamped[1], clamped[2])
    }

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
