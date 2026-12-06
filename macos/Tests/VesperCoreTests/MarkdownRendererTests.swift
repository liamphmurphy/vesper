import AppKit
import XCTest
@testable import VesperCore

/// The attributed text the native renderer draws, checked against the web's markdown.tsx behaviour.
@MainActor
final class MarkdownRendererTests: XCTestCase {
    let theme = ThemeTokens(mode: .light, colors: ["accent": "#2A78D6", "text": "#111111", "text-tertiary": "#999999"])

    func render(_ md: String, chat: Bool = false, citations: [Int] = [], options: MarkdownRenderOptions = MarkdownRenderOptions()) -> MarkdownRendering {
        var options = options
        options.codeBlocks = options.codeBlocks || chat
        return MarkdownRenderer.render(MarkdownParser.parse(md, chat: chat, citations: citations), theme: theme, options: options)
    }

    func attribute(_ key: NSAttributedString.Key, of substring: String, in rendering: MarkdownRendering) -> Any? {
        let range = (rendering.text.string as NSString).range(of: substring)
        XCTAssertNotEqual(range.location, NSNotFound, "\(substring) not rendered")
        guard range.location != NSNotFound else { return nil }
        return rendering.text.attribute(key, at: range.location, effectiveRange: nil)
    }

    /// Every fixture renders all of its text, in order: nothing the web shows goes missing.
    func testEveryFixtureRendersItsTextInOrder() throws {
        let tests = MarkdownSnapshotTests()
        for fixture in try tests.fixtures() {
            let expected = try tests.expected(fixture.name)
            var fragments: [String] = []
            func collect(_ node: Any) {
                guard let node = node as? [String: Any] else { return }
                if let type = node["type"] as? String, ["text", "inlineCode"].contains(type), let value = node["value"] as? String {
                    fragments += value.split(whereSeparator: \.isWhitespace).map(String.init)
                }
                (node["children"] as? [Any])?.forEach(collect)
                (node["footnotes"] as? [Any])?.forEach(collect)
            }
            collect(expected["ast"] as Any)
            let source = try String(contentsOf: MarkdownSnapshotTests.root.appendingPathComponent("fixtures/\(fixture.name).md"), encoding: .utf8)
            let rendering = MarkdownRenderer.render(MarkdownParser.parse(source, chat: fixture.chat ?? false, citations: fixture.cites ?? []), theme: theme, options: MarkdownRenderOptions(codeBlocks: fixture.chat ?? false))
            let text = rendering.text.string.replacingOccurrences(of: "\u{2028}", with: " ")
            var cursor = text.startIndex
            for fragment in fragments {
                guard let found = text.range(of: fragment, range: cursor..<text.endIndex) else {
                    XCTFail("fixture \(fixture.name): \"\(fragment)\" missing or out of order")
                    break
                }
                cursor = found.upperBound
            }
        }
    }

    func testSoftBreaksAreSpacesAndHardBreaksStayInTheParagraph() {
        let r = render("one\ntwo\\\nthree")
        XCTAssertEqual(r.text.string, "one two\u{2028}three")
    }

    func testWikiLinksFollowTheirResolution() {
        var options = MarkdownRenderOptions()
        let pending = render("See [[Roadmap]].", options: options)
        XCTAssertEqual(MarkdownParser.parse("See [[Roadmap]] and [[Roadmap]].").wikiRefs, ["Roadmap"])
        XCTAssertNil(attribute(.link, of: "Roadmap", in: pending))

        options.links = ["Roadmap": .resolved(href: "/knowledge/pages/roadmap", title: "Page · Roadmap")]
        let resolved = render("See [[Roadmap]].", options: options)
        XCTAssertEqual((attribute(.link, of: "Roadmap", in: resolved) as? URL)?.absoluteString, "/knowledge/pages/roadmap")
        XCTAssertEqual(attribute(.toolTip, of: "Roadmap", in: resolved) as? String, "Page · Roadmap")

        options.links = ["Roadmap": .unresolved]
        let ghost = render("See [[Roadmap]].", options: options)
        let url = attribute(.link, of: "Roadmap", in: ghost) as? URL
        XCTAssertEqual(url.flatMap(MarkdownLinkTarget.init(url:)), .ghost(target: "Roadmap"))
        XCTAssertNotNil(attribute(.underlineStyle, of: "Roadmap", in: ghost))
    }

    func testChatLinksTicketKeysAndCitations() {
        let r = render("PAY-214 shipped [1].", chat: true, citations: [1])
        XCTAssertEqual(MarkdownParser.parse("PAY-214 shipped [1].", chat: true, citations: [1]).wikiRefs, ["PAY-214"])
        let cite = attribute(.link, of: "\u{202F}1\u{202F}", in: r) as? URL
        XCTAssertEqual(cite.flatMap(MarkdownLinkTarget.init(url:)), .citation(1))
    }

    func testChatCodeFenceHasAHeaderAndPaletteColours() throws {
        var options = MarkdownRenderOptions(codeBlocks: true)
        let plain = render("```go\nfunc main() {}\n```", options: options)
        XCTAssertEqual(MarkdownParser.parse("```go\nfunc main() {}\n```").codeBlocks, [MarkdownCodeBlock(code: "func main() {}", language: "go")])
        XCTAssertTrue(plain.text.string.hasPrefix("go\tCopy\n"))
        XCTAssertEqual((attribute(.link, of: "Copy", in: plain) as? URL).flatMap(MarkdownLinkTarget.init(url:)), .copyCode(0))
        XCTAssertEqual(plain.rightTabStops.count, 1)
        XCTAssertEqual(plain.rightTabStops[0].minLocation, 60)
        XCTAssertEqual(plain.rightTabStops[0].trailingInset, 12)

        options.highlights = [0: [[CodeToken(content: "func", light: "#D73A49", dark: "#F97583"), CodeToken(content: " main() {}", light: "#24292E", dark: "#E1E4E8")]]]
        let colored = render("```go\nfunc main() {}\n```", options: options)
        let keyword = try XCTUnwrap(attribute(.foregroundColor, of: "func", in: colored) as? NSColor)
        let expected = try XCTUnwrap(RGBA(hex: CodePalette.light.series[7]))
        XCTAssertEqual(keyword.redComponent, expected.red, accuracy: 0.01)
        XCTAssertEqual(keyword.blueComponent, expected.blue, accuracy: 0.01)
    }

    func testRequiresRerenderOnWidthChangeOnlyForTablesLoadedImagesAndLoadedDisplayMath() {
        let proseAndCode = MarkdownParser.parse(
            """
            # Heading

            Some prose with `inlineCode`, **bold**, and a list:
            - First item
            - Second item

            ```swift
            let x = 1
            ```
            """,
            chat: true
        )
        XCTAssertFalse(proseAndCode.requiresRerenderOnWidthChange(loadedImageURLs: [], loadedDisplayMath: []))
        XCTAssertTrue(render("Plain prose paragraph.").rightTabStops.isEmpty)

        let tableDoc = MarkdownParser.parse("| A | B |\n| --- | --- |\n| 1 | 2 |", chat: true)
        XCTAssertTrue(tableDoc.requiresRerenderOnWidthChange(loadedImageURLs: [], loadedDisplayMath: []))

        let imageDoc = MarkdownParser.parse("Look ![chart](https://example.com/chart.png)", chat: true)
        XCTAssertFalse(imageDoc.requiresRerenderOnWidthChange(loadedImageURLs: [], loadedDisplayMath: []))
        XCTAssertFalse(imageDoc.requiresRerenderOnWidthChange(loadedImageURLs: ["https://example.com/other.png"], loadedDisplayMath: []))
        XCTAssertTrue(imageDoc.requiresRerenderOnWidthChange(loadedImageURLs: ["https://example.com/chart.png"], loadedDisplayMath: []))

        let mathDoc = MarkdownParser.parse("$$\nE = mc^2\n$$", chat: true)
        XCTAssertFalse(mathDoc.requiresRerenderOnWidthChange(loadedImageURLs: [], loadedDisplayMath: []))
        XCTAssertTrue(mathDoc.requiresRerenderOnWidthChange(loadedImageURLs: [], loadedDisplayMath: ["E = mc^2"]))
    }

    func testLongChatCodeFoldsAfterTwentyLines() {
        let code = (1...25).map { "line \($0)" }.joined(separator: "\n")
        var options = MarkdownRenderOptions(codeBlocks: true)
        let folded = render("```\n\(code)\n```", options: options)
        XCTAssertTrue(folded.text.string.contains("line 20"))
        XCTAssertFalse(folded.text.string.contains("line 21"))
        XCTAssertEqual((attribute(.link, of: "Show 5 more lines", in: folded) as? URL).flatMap(MarkdownLinkTarget.init(url:)), .toggleCode(0))
        options.expandedCodeBlocks = [0]
        let open = render("```\n\(code)\n```", options: options)
        XCTAssertTrue(open.text.string.contains("line 25"))
        XCTAssertTrue(open.text.string.contains("Show less"))
    }

    func testOutsideTheChatCodeIsAPlainBox() throws {
        let r = render("```go\nfunc main() {}\n```")
        XCTAssertEqual(r.text.string, "func main() {}")
        let decoration = try XCTUnwrap(r.text.attribute(.markdownDecoration, at: 0, effectiveRange: nil) as? MarkdownDecoration)
        XCTAssertEqual(decoration.box?.isFirst, true)
        XCTAssertEqual(decoration.box?.isLast, true)
    }

    func testListsGetMarkersAndTaskListsCheckboxes() {
        XCTAssertEqual(render("- a\n- b").text.string, "\t•\ta\n\t•\tb")
        XCTAssertEqual(render("3. a\n4. b").text.string, "\t3.\ta\n\t4.\tb")
        let tasks = render("- [x] done\n- [ ] open").text.string
        XCTAssertTrue(tasks.contains("done") && tasks.contains("open"))
        XCTAssertFalse(tasks.contains("•"))
    }

    func testQuoteBarsSpanTheQuote() throws {
        let r = render("> one\n>\n> two\n\nafter")
        let ns = r.text.string as NSString
        let first = try XCTUnwrap(r.text.attribute(.markdownDecoration, at: ns.range(of: "one").location, effectiveRange: nil) as? MarkdownDecoration)
        let second = try XCTUnwrap(r.text.attribute(.markdownDecoration, at: ns.range(of: "two").location, effectiveRange: nil) as? MarkdownDecoration)
        XCTAssertEqual(first.quoteBars.map(\.isFirst), [true])
        XCTAssertEqual(first.quoteBars.map(\.isLast), [false])
        XCTAssertEqual(second.quoteBars.map(\.isLast), [true])
        XCTAssertNil(r.text.attribute(.markdownDecoration, at: ns.range(of: "after").location, effectiveRange: nil))
    }

    func testTablesAreTabbedRowsInOneBox() throws {
        let r = render("| A | B |\n| - | -: |\n| 1 | 2 |\n| 3 | 4 |")
        XCTAssertEqual(r.text.string, "\tA\tB\n\t1\t2\n\t3\t4")
        let ns = r.text.string as NSString
        let boxes = try ["A", "1", "3"].map { try XCTUnwrap((r.text.attribute(.markdownDecoration, at: ns.range(of: $0).location, effectiveRange: nil) as? MarkdownDecoration)?.box) }
        XCTAssertEqual(boxes.map(\.isFirst), [true, false, false])
        XCTAssertEqual(boxes.map(\.isLast), [false, false, true])
        XCTAssertNotNil(boxes[0].fill)
        let style = try XCTUnwrap(r.text.attribute(.paragraphStyle, at: 0, effectiveRange: nil) as? NSParagraphStyle)
        XCTAssertEqual(style.tabStops.map(\.alignment), [.left, .right])
    }

    func testFootnotesListAtTheEndWithBackLinks() {
        let r = render("Claim[^a].\n\n[^a]: The note.")
        XCTAssertEqual(r.text.string, "Claim1.\n\t1.\tThe note. ↩")
        XCTAssertEqual((attribute(.link, of: "↩", in: r) as? URL).flatMap(MarkdownLinkTarget.init(url:)), .footnoteReference(1))
        XCTAssertEqual(r.footnotes[1], ("Claim1.\n" as NSString).length)
        XCTAssertEqual(r.footnoteReferences[1], 0)
    }

    func testDocumentHeadingsGetAnchors() {
        let r = render("# Notes\n\ntext\n\n## Notes", options: MarkdownRenderOptions(anchors: true))
        XCTAssertEqual(r.anchors["notes"], 0)
        XCTAssertNotNil(r.anchors["notes-2"])
        XCTAssertEqual(MarkdownAnchors.slug("Hello, World 2!"), "hello-world-2")
        XCTAssertEqual(MarkdownAnchors.slug("¿?"), "section")
    }

    func testImagesShowTheirAltTextUntilLoaded() {
        let md = "![A cat](https://example.com/cat.png)"
        XCTAssertEqual(MarkdownParser.parse(md).imageURLs, ["https://example.com/cat.png"])
        XCTAssertEqual(render(md).text.string, "A cat")
        let image = NSImage(size: NSSize(width: 10, height: 10))
        let loaded = render(md, options: MarkdownRenderOptions(images: ["https://example.com/cat.png": image]))
        XCTAssertNotNil(loaded.text.attribute(.attachment, at: 0, effectiveRange: nil))
    }

    func testRawHTMLShowsAsText() {
        XCTAssertEqual(render("<b>hi</b> there").text.string, "<b>hi</b> there")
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

    func testTableColumnWidthsStretchNarrowAndClampOverflowingTables() throws {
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

        // Rendered wide table keeps every tab stop within options.width.
        let md = """
        | Very Long Header One | Very Long Header Two | Very Long Header Three | Very Long Header Four |
        | --- | --- | --- | --- |
        | Alpha long column content | Beta long column content | Gamma long column content | Delta long column content |
        """
        let r = render(md, options: MarkdownRenderOptions(width: 360))
        let style = try XCTUnwrap(r.text.attribute(.paragraphStyle, at: 0, effectiveRange: nil) as? NSParagraphStyle)
        XCTAssertEqual(style.tabStops.count, 4)
        for stop in style.tabStops {
            XCTAssertLessThan(stop.location, 360)
        }
    }

    func testMarkdownViewSegmenterExtractsTopLevelCodeAndTablesPreservingCodeIndices() {
        let md = """
        Intro text.

        - Nested item:
          ```python
          x = 1
          ```

        ```swift
        let top = 2
        ```

        | A | B |
        | - | - |
        | 1 | 2 |

        Outro with footnote[^1].

        [^1]: Footnote code:
            ```go
            func f() {}
            ```
        """
        let doc = MarkdownParser.parse(md, chat: true)
        XCTAssertEqual(doc.codeBlocks.count, 3)

        let segments = MarkdownViewSegmenter.segment(doc, extractCodeBlocks: true, extractTables: true)
        XCTAssertEqual(segments.count, 4)

        guard case .rich(_, let firstMap) = segments[0] else {
            return XCTFail("Expected leading rich segment")
        }
        XCTAssertEqual(firstMap, [0])

        guard case .codeBlock(let idx, let info, let code) = segments[1] else {
            return XCTFail("Expected extracted top-level code block")
        }
        XCTAssertEqual(idx, 1)
        XCTAssertEqual(info, "swift")
        XCTAssertEqual(code, "let top = 2")

        guard case .table(let table) = segments[2] else {
            return XCTFail("Expected extracted table")
        }
        XCTAssertEqual(table.header.count, 2)

        guard case .rich(let trailingDoc, let trailingMap) = segments[3] else {
            return XCTFail("Expected trailing rich segment with footnotes")
        }
        XCTAssertEqual(trailingDoc.footnotes.count, 1)
        XCTAssertEqual(trailingMap, [2])

        // Fast-path: plain prose stays a single rich segment.
        let plainDoc = MarkdownParser.parse("Just a paragraph.", chat: true)
        let plainSegments = MarkdownViewSegmenter.segment(plainDoc, extractCodeBlocks: true, extractTables: true)
        XCTAssertEqual(plainSegments.count, 1)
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

    func testChatWorkspaceFileLinksRenderWithInlineCodePillLinkAndTooltip() throws {
        let doc = MarkdownParser.parse("Inspect `server/internal/runs/scheduled.go:513-585` and [go.mod](file:///workspace/server/go.mod#L3).", chat: true)
        let r = MarkdownRenderer.render(doc, theme: theme, options: MarkdownRenderOptions(textStyle: .chat))

        let codeLink = try XCTUnwrap(attribute(.link, of: "server/internal/runs/scheduled.go:513-585", in: r) as? URL)
        XCTAssertEqual(
            MarkdownLinkTarget(url: codeLink),
            .workspaceFile(WorkspaceFileReference(path: "server/internal/runs/scheduled.go", line: 513, endLine: 585))
        )
        XCTAssertNotNil(attribute(.markdownInlineCode, of: "server/internal/runs/scheduled.go:513-585", in: r) as? MarkdownInlineCodeStyle)
        XCTAssertEqual(
            attribute(.toolTip, of: "server/internal/runs/scheduled.go:513-585", in: r) as? String,
            "Open server/internal/runs/scheduled.go (lines 513–585)"
        )

        let explicitLink = try XCTUnwrap(attribute(.link, of: "go.mod", in: r) as? URL)
        XCTAssertEqual(
            MarkdownLinkTarget(url: explicitLink),
            .workspaceFile(WorkspaceFileReference(path: "server/go.mod", line: 3))
        )
        XCTAssertEqual(attribute(.toolTip, of: "go.mod", in: r) as? String, "Open server/go.mod at line 3")
    }
}
