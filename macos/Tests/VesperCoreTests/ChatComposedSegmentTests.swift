import XCTest
@testable import VesperCore

/// A ` ```ui ` composition reaches the shells as its own segment (not a code block), and its visual
/// parts map back onto the fences the shells already draw.
final class ChatComposedSegmentTests: XCTestCase {
    func testUiFenceBecomesComposedSegment() {
        let body = """
        Here she is.

        ```ui
        <Subject title="Ada" kind="person"><Image url="https://a.example/ada.jpg"/></Subject>
        ```
        """
        let segments = ChatTranscriptLogic.parseSegments(body)
        XCTAssertEqual(segments.count, 2)
        guard case .composed(let source) = segments[1] else {
            return XCTFail("expected a composed segment, got \(segments[1])")
        }
        XCTAssertTrue(source.hasPrefix("<Subject"))
    }

    func testLoweredPicturesCarryOnlySafeHttpsURLs() throws {
        let tree = try rbUiLower(
            source: #"<Gallery kind="place"><Image url="https://a.example/1.jpg"/><Image url="javascript:alert(1)"/></Gallery>"#,
            values: [],
            streaming: false
        )
        guard case .template(let template) = tree.nodes[Int(tree.nodes[0].children[0])].part else {
            return XCTFail("expected a template, got \(tree.nodes)")
        }
        XCTAssertEqual(template.items[0].pictures.map(\.url), ["https://a.example/1.jpg", nil])
        XCTAssertEqual(template.frame.kind, .place)
    }

    func testVisualPartsMapOntoExistingFences() throws {
        let tree = try rbUiLower(
            source: #"<Chart type="bar" categories="A,B"><Series name="S" values="1,2"/></Chart>"#,
            values: [],
            streaming: false
        )
        guard case .visual(let fence, let source) = tree.nodes[Int(tree.nodes[0].children[0])].part else {
            return XCTFail("expected a visual, got \(tree.nodes)")
        }
        guard case .chart = ChatTranscriptLogic.visualSegment(fence: fence, source: source) else {
            return XCTFail("expected a chart segment")
        }
    }
}
