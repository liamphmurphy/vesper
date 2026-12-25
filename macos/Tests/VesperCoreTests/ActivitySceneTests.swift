import CoreGraphics
import Foundation
import XCTest
@testable import VesperCore

final class ActivitySceneTests: XCTestCase {
    private static let fixturesURL = URL(fileURLWithPath: #filePath)
        .deletingLastPathComponent()
        .deletingLastPathComponent()
        .deletingLastPathComponent()
        .deletingLastPathComponent()
        .appendingPathComponent("protocol/activity-scenes/fixtures.json")

    private struct Fixtures: Decodable {
        var kinds: [String]
    }

    /// The companion maps tools to these kinds and hands the raw value to the shared artwork
    /// catalog, so the names must stay the shared ones, in order.
    func testKindsMatchTheSharedCatalog() throws {
        let fixtures = try JSONDecoder().decode(Fixtures.self, from: Data(contentsOf: Self.fixturesURL))
        XCTAssertEqual(ActivitySceneKind.allCases.map(\.rawValue), fixtures.kinds)
    }

    // MARK: - SVG paths (mockup documents)

    func testSVGPathParserSupportsAllCommandsArcsAndTrimming() {
        // Basic commands + smooth curves + closepath.
        let path = SVGPathParser.parseUncached("M0 0 L10 0 H20 V10 C20 20 30 20 30 10 S40 0 40 10 Q45 20 50 10 T60 10 Z")
        XCTAssertFalse(path.isEmpty)
        XCTAssertGreaterThan(SVGPathParser.totalLength(path), 60)

        // Compact arc flag syntax from persona & canvas scenes.
        let circleArc = SVGPathParser.parseUncached("M66 13a8 8 0 1 1-.01 0")
        let box = circleArc.boundingBoxOfPath
        XCTAssertEqual(box.minX, 58, accuracy: 0.2)
        XCTAssertEqual(box.maxX, 74, accuracy: 0.2)
        XCTAssertEqual(box.minY, 13, accuracy: 0.2)
        XCTAssertEqual(box.maxY, 29, accuracy: 0.2)

        let cloud = SVGPathParser.parseUncached("M92 28a8 8 0 0 1 0-16 11 11 0 0 1 21-2 9 9 0 0 1 3 18z")
        XCTAssertFalse(cloud.isEmpty)
        XCTAssertGreaterThan(SVGPathParser.totalLength(cloud), 60)

        // Multi-subpath pathLength=1 trimming (`connector` scene).
        let multi = SVGPathParser.parseUncached("M64 23H82M64 33H82")
        XCTAssertEqual(SVGPathParser.totalLength(multi), 36, accuracy: 1e-4)
        XCTAssertTrue(SVGPathParser.trimmedPath(multi, from: 0, to: 0).isEmpty)
        XCTAssertEqual(SVGPathParser.totalLength(SVGPathParser.trimmedPath(multi, from: 0, to: 0.5)), 18, accuracy: 1e-3)
        XCTAssertEqual(SVGPathParser.totalLength(SVGPathParser.trimmedPath(multi, from: 0, to: 1.0)), 36, accuracy: 1e-3)

        // Cubic curve midpoint trim.
        let cubic = SVGPathParser.parseUncached("M0 0 C0 50 100 50 100 0")
        let fullLen = SVGPathParser.totalLength(cubic)
        let halfLen = SVGPathParser.totalLength(SVGPathParser.trimmedPath(cubic, from: 0, to: 0.5))
        XCTAssertEqual(halfLen, fullLen * 0.5, accuracy: 1.0)
    }
}
