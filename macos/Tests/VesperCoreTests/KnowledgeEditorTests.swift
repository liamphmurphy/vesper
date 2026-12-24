import AppKit
import Foundation
import XCTest
@testable import VesperCore

final class KnowledgeEditorTests: XCTestCase {
    // MARK: - 1. Live-Preview Syntax

    func testLivePreviewHidesAndRevealsSyntaxAroundCursor() {
        let md = "See [[Architecture/ADR 1|ADR 1]] and ![[diagram.png]] #design/v2 ^blk-42\n"
        let tokens = KnowledgeMarkdownSyntax.scan(md)
        XCTAssertTrue(tokens.contains { if case .wikiLink = $0.kind { return true }; return false })
        XCTAssertTrue(tokens.contains { if case .embed = $0.kind { return true }; return false })
        XCTAssertTrue(tokens.contains { if case .tag = $0.kind { return true }; return false })
        XCTAssertTrue(tokens.contains { if case .blockID = $0.kind { return true }; return false })

        // Caret at offset 0: wikilink delimiters should be hidden.
        let away = KnowledgeMarkdownSyntax.livePreview(in: md, selection: NSRange(location: 0, length: 0))
        XCTAssertFalse(away.hiddenRanges.isEmpty)

        // Caret inside [[Architecture/ADR 1|ADR 1]]: that token's delimiters reveal.
        let linkToken = try! XCTUnwrap(tokens.first { if case .wikiLink = $0.kind { return true }; return false })
        let inside = KnowledgeMarkdownSyntax.livePreview(in: md, selection: NSRange(location: linkToken.range.location + 2, length: 0))
        XCTAssertLessThan(inside.hiddenRanges.count, away.hiddenRanges.count)
    }

    private func visibleMarkdown(_ md: String, state: KnowledgeLivePreviewState) -> String {
        let ns = md as NSString
        var hidden = Array(repeating: false, count: ns.length)
        for range in state.hiddenRanges {
            let start = max(0, range.location)
            let end = min(ns.length, range.location + range.length)
            if start < end {
                for i in start..<end { hidden[i] = true }
            }
        }
        var out = ""
        var i = 0
        while i < ns.length {
            if hidden[i] {
                i += 1
                continue
            }
            var j = i + 1
            while j < ns.length && !hidden[j] { j += 1 }
            out += ns.substring(with: NSRange(location: i, length: j - i))
            i = j
        }
        return out
    }

    func testWikiLinksHideFolderPathsToShowDisplayTitleAndRevealOnEdit() throws {
        let md = "Before [[Campaign/Sessions/Session 27]] and [[Campaign/Sessions/Session 27#Summary|Recap]]. After."
        let tokens = KnowledgeMarkdownSyntax.scan(md)
        let wikiTokens = tokens.filter { if case .wikiLink = $0.kind { return true }; return false }
        XCTAssertEqual(wikiTokens.count, 2)

        let ns = md as NSString
        let pathLink = wikiTokens[0]
        XCTAssertEqual(ns.substring(with: pathLink.contentRange), "Session 27")
        XCTAssertEqual(pathLink.syntaxRanges.map { ns.substring(with: $0) }, ["[[Campaign/Sessions/", "]]"])

        let aliasedLink = wikiTokens[1]
        XCTAssertEqual(ns.substring(with: aliasedLink.contentRange), "Recap")

        // Unfocused and caret-outside both show only display titles, never full paths.
        let unfocused = KnowledgeMarkdownSyntax.livePreview(in: md, selection: nil, isFocused: false)
        XCTAssertEqual(visibleMarkdown(md, state: unfocused), "Before Session 27 and Recap. After.")

        let away = KnowledgeMarkdownSyntax.livePreview(in: md, selection: NSRange(location: 0, length: 0), isFocused: true)
        XCTAssertEqual(visibleMarkdown(md, state: away), "Before Session 27 and Recap. After.")

        // Clicking inside the visible title reveals the full source path for editing.
        let inside = KnowledgeMarkdownSyntax.livePreview(
            in: md,
            selection: NSRange(location: pathLink.contentRange.location + 2, length: 0),
            isFocused: true
        )
        XCTAssertEqual(
            visibleMarkdown(md, state: inside),
            "Before [[Campaign/Sessions/Session 27]] and Recap. After."
        )

        // Active Cmd+F match inside the hidden folder prefix reveals the token even while Find bar holds focus.
        let campaignRange = ns.range(of: "Campaign")
        let findRevealed = KnowledgeMarkdownSyntax.livePreview(
            in: md,
            selection: NSRange(location: 0, length: 0),
            isFocused: false,
            activeFindMatch: campaignRange
        )
        XCTAssertEqual(
            visibleMarkdown(md, state: findRevealed),
            "Before [[Campaign/Sessions/Session 27]] and Recap. After."
        )

        // Underlying markdown stays byte-for-byte untouched.
        XCTAssertEqual(KnowledgeEditorDocument(markdown: md).serialize(), md)
    }

    func testWikiLinkDisplayTitleEdgeCases() {
        let cases: [(markdown: String, expectedVisible: String)] = [
            ("See [[Campaign/Sessions/Session 27#Summary]].", "See Session 27#Summary."),
            ("See [[Campaign/Sessions/Session 27#Q1/Q2 Review]].", "See Session 27#Q1/Q2 Review."),
            ("Ref [[Campaign/Sessions/Session 27#^intro-1]] and [[Campaign/Sessions/Session 27^intro-2]].", "Ref Session 27#^intro-1 and Session 27^intro-2."),
            ("[[Top Level Note]]", "Top Level Note"),
            ("[[#Section/Part 2]]", "#Section/Part 2"),
            ("[[Campaign/Sessions/]]", "Campaign/Sessions/"),
            ("[[Campaign/Sessions/Session 27|]]", "Session 27"),
            ("[[Campaign/Sessions/Session 27|Foo | Bar]]", "Foo | Bar"),
            ("[[Campaign/Sessions/Session 27\\|Recap]]", "Recap"),
            ("[[🎲 Campaign/🗺️ Sessions/Café Session 27]]", "Café Session 27"),
            ("![[Campaign/Maps/tavern.png|400]]", "tavern.png"),
            ("![[Campaign/Maps/tavern.png|Tavern Map|400]]", "Tavern Map"),
        ]

        for sample in cases {
            let state = KnowledgeMarkdownSyntax.livePreview(in: sample.markdown, selection: nil, isFocused: false)
            XCTAssertEqual(
                visibleMarkdown(sample.markdown, state: state),
                sample.expectedVisible,
                "Unexpected visible text for \(sample.markdown)"
            )
        }
    }

    @MainActor
    func testTextKit2HiddenWikiLinkFolderPrefixTakesNegligibleWidth() throws {
        func measureLineWidth(_ text: String, hideSyntax: Bool) -> (lines: Int, width: CGFloat) {
            let contentStorage = NSTextContentStorage()
            let layoutManager = NSTextLayoutManager()
            let container = NSTextContainer(size: CGSize(width: 600, height: CGFloat.greatestFiniteMagnitude))
            container.lineFragmentPadding = 0
            layoutManager.textContainer = container
            contentStorage.addTextLayoutManager(layoutManager)

            let attr = NSMutableAttributedString(string: text, attributes: [
                .font: NSFont.systemFont(ofSize: 14),
            ])
            if hideSyntax {
                let preview = KnowledgeMarkdownSyntax.livePreview(in: text, selection: nil, isFocused: false)
                let hiddenAttrs: [NSAttributedString.Key: Any] = [
                    .font: NSFont.systemFont(ofSize: 0.01),
                    .foregroundColor: NSColor.clear,
                    .backgroundColor: NSColor.clear,
                ]
                for range in preview.hiddenRanges {
                    attr.addAttributes(hiddenAttrs, range: range)
                }
            }
            contentStorage.attributedString = attr
            layoutManager.ensureLayout(for: layoutManager.documentRange)

            var lineCount = 0
            var maxWidth: CGFloat = 0
            layoutManager.enumerateTextLayoutFragments(from: layoutManager.documentRange.location, options: [.ensuresLayout]) { frag in
                for line in frag.textLineFragments {
                    lineCount += 1
                    maxWidth = max(maxWidth, line.typographicBounds.width)
                }
                return true
            }
            return (lineCount, maxWidth)
        }

        let linked = measureLineWidth(
            "See [[My Long Campaign Folder/Arc Two/Session Notes/Session 27]] tonight.",
            hideSyntax: true
        )
        let plain = measureLineWidth("See Session 27 tonight.", hideSyntax: false)
        XCTAssertEqual(linked.lines, 1)
        XCTAssertEqual(linked.width, plain.width, accuracy: 2.0)
    }

    // MARK: - 2. Table Tiptap Padded Serialization

    /// Parses and serializes through the Rust table core (cases live in `editor/table.rs`).
    func testTableRoundTripsThroughRust() {
        let md = """
        | Name | Status |
        | --- | --- |
        | Alpha | Done |
        """
        let table = keTableParseTables(markdown: md)[0]
        XCTAssertEqual(table.serialize(), md)
    }

    // MARK: - 3. Mandatory Byte-for-Byte Round-Trip Corpus Test (Epic Criterion 4)

    func testRoundTripCorpusIsByteForByteUnchangedWithoutEdits() {
        let corpus: [(name: String, content: String)] = [
            ("empty", ""),
            ("single-line-no-newline", "Hello [[World]] #tag"),
            ("frontmatter-and-wikilinks", "---\ntitle: Umbra Session 12\ntags: [dnd, campaign/umbra]\ndate: 2026-11-20\n---\n\n# Session 12\n\nMet [[Elminster|The Sage]] at [[Waterdeep#Yawning Portal]] ^intro-1\n"),
            ("obsidian-embeds-and-callouts", "> [!NOTE] Important\n> Embedded diagram: ![[maps/tavern.png]] and ![[handout.pdf]]\n\nNormal paragraph with **bold**, _italic_, and `[[not-a-link]]`.\n"),
            ("uneven-pipe-table", "Before\n\n|a|b|\n|-|-|\n|1|2|\n\nAfter\n"),
            ("aligned-table", "| Left | Center | Right |\n| :--- | :----: | ----: |\n| foo  |  bar   |   baz |\n"),
            ("multiple-tables", "Intro\n\n| A | B |\n| --- | --- |\n| 1 | 2 |\n\nMiddle text ^mid\n\n| X | Y | Z |\n| --- | --- | --- |\n| p | q | r |\n"),
            ("fenced-code-with-pipes", "```md\n| Not | A Table |\n| --- | --- |\n[[NotALink]] #NotATag\n```\n"),
            ("crlf-endings", "Line one\r\n\r\n| H1 | H2 |\r\n| --- | --- |\r\n| v1 | v2 |\r\n\r\nLine two\r\n"),
            ("trailing-spaces-and-blanks", "Line with two trailing spaces  \n\n\n   \nEnd"),
            ("unicode-and-emoji", "# Café & 日本語 🗺️\n\n| Item | Cost |\n| --- | --- |\n| Potion 🧪 | 50 gp |\n"),
            ("nested-lists-and-block-ids", "- Parent #top\n  - Child [[Sub Page]] ^child-1\n    1. Numbered step\n"),
        ]

        for sample in corpus {
            let doc = KnowledgeEditorDocument(markdown: sample.content)
            XCTAssertFalse(doc.isDirty, "Untouched document \(sample.name) should not be dirty")
            let saved = doc.serialize()
            XCTAssertEqual(
                Data(saved.utf8),
                Data(sample.content.utf8),
                "Round-trip byte mismatch for corpus page '\(sample.name)'"
            )
        }
    }
}
