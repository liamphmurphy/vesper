import Foundation
import XCTest
@testable import VesperCore

/// The native renderer against the web's: each fixture in protocol/markdown/fixtures goes through
/// `MarkdownParser`, and AST snapshots must match what
/// the web renderer wrote into protocol/markdown/expected.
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
}
