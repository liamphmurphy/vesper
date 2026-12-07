import Foundation
import XCTest
@testable import VesperCore

/// The native renderer against the web's: each fixture in protocol/markdown/fixtures goes through
/// `MarkdownParser` and `CodeHighlighter`, and AST snapshots must match what
/// web/scripts/markdown-fixtures.mjs wrote into protocol/markdown/expected.
final class MarkdownSnapshotTests: XCTestCase {
    static let root = URL(fileURLWithPath: #filePath)
        .deletingLastPathComponent().deletingLastPathComponent().deletingLastPathComponent().deletingLastPathComponent()
        .appendingPathComponent("protocol/markdown")

    struct Fixture: Decodable {
        var name: String
        var chat: Bool?
        var cites: [Int]?
    }

    func fixtures() throws -> [Fixture] {
        try JSONDecoder().decode([Fixture].self, from: Data(contentsOf: Self.root.appendingPathComponent("fixtures.json")))
    }

    func expected(_ name: String) throws -> [String: Any] {
        let data = try Data(contentsOf: Self.root.appendingPathComponent("expected/\(name).json"))
        return try XCTUnwrap(JSONSerialization.jsonObject(with: data) as? [String: Any])
    }

    func document(_ fixture: Fixture) throws -> MarkdownDocument {
        let source = try String(contentsOf: Self.root.appendingPathComponent("fixtures/\(fixture.name).md"), encoding: .utf8)
        return MarkdownParser.parse(source, chat: fixture.chat ?? false, citations: fixture.cites ?? [])
    }

    /// Sorted, indented JSON, so a mismatch shows as a readable diff.
    func canonical(_ value: Any) throws -> String {
        String(decoding: try JSONSerialization.data(withJSONObject: value, options: [.prettyPrinted, .sortedKeys, .fragmentsAllowed]), as: UTF8.self)
    }

    func testFixturesParseToTheWebStructure() throws {
        let all = try fixtures()
        XCTAssertGreaterThanOrEqual(all.count, 6)
        for fixture in all {
            let want = try canonical(try XCTUnwrap(try expected(fixture.name)["ast"]))
            let got = try canonical(try document(fixture).snapshot())
            XCTAssertEqual(got, want, "fixture \(fixture.name)")
        }
    }

    func testNativeHighlighterHighlightsAllFixtureCodeBlocks() async throws {
        let highlighter = CodeHighlighter()
        var languages = Set<String>()
        for fixture in try fixtures() {
            let expectedBlocks = try XCTUnwrap(try expected(fixture.name)["code"] as? [[String: Any]])
            let blocks = try document(fixture).codeBlocks.compactMap { block in block.language.map { (block.code, $0) } }
            XCTAssertEqual(blocks.count, expectedBlocks.count, "fixture \(fixture.name): highlighted blocks")
            for ((code, language), want) in zip(blocks, expectedBlocks) {
                XCTAssertEqual(language, want["lang"] as? String)
                languages.insert(language)
                let tokens = await highlighter.highlight(code, language: language)
                let loadError = await highlighter.loadError
                let lines = try XCTUnwrap(tokens, "\(language) didn't highlight: \(loadError ?? "")")
                let expectedLines = code.components(separatedBy: "\n")
                XCTAssertEqual(lines.count, expectedLines.count, "fixture \(fixture.name), \(language): line count")
                for (gotLine, wantLine) in zip(lines, expectedLines) {
                    let rejoined = gotLine.map(\.content).joined()
                    XCTAssertEqual(rejoined, wantLine, "fixture \(fixture.name), \(language): round-trip line")
                    for token in gotLine {
                        let light = try XCTUnwrap(token.light, "missing light hex in \(language)")
                        let dark = try XCTUnwrap(token.dark, "missing dark hex in \(language)")
                        XCTAssertEqual(light.count, 7)
                        XCTAssertNotNil(RGBA(hex: light), "invalid light hex \(light) in \(language)")
                        XCTAssertEqual(dark.count, 7)
                        XCTAssertNotNil(RGBA(hex: dark), "invalid dark hex \(dark) in \(language)")
                        XCTAssertNotNil(RGBA(hex: CodePalette.light.color(for: light)))
                        XCTAssertNotNil(RGBA(hex: CodePalette.dark.color(for: dark)))
                    }
                }
            }
        }
        XCTAssertTrue(languages.isSuperset(of: ["go", "typescript", "python", "json", "shellscript"]), "\(languages)")
    }

    func testHighlighterKnowsTheWebsLanguages() async {
        let highlighter = CodeHighlighter()
        let languages = await highlighter.languages()
        XCTAssertEqual(languages.count, 26)
        XCTAssertTrue(languages.contains("tsx"))
        let unknown = await highlighter.highlight("x", language: "cobol")
        XCTAssertNil(unknown)
    }
}
