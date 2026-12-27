import XCTest
@testable import VesperCore

final class CompanionFeaturesTests: XCTestCase {
    private func features(_ rows: [(API.WorkspaceFeatureKey, Bool)]) -> API.WorkspaceFeatures {
        API.WorkspaceFeatures(features: rows.map {
            .init(description: "", enabled: $0.1, key: $0.0, name: $0.0.rawValue)
        })
    }

    func testOnlyAnExplicitOffHidesAFeature() {
        let set = features([(.learning, false), (.reader, true)])
        XCTAssertFalse(CompanionFeatures.isOn(.learning, in: set))
        XCTAssertTrue(CompanionFeatures.isOn(.reader, in: set))
        // A key this server doesn't list (an older server) stays on.
        XCTAssertTrue(CompanionFeatures.isOn(.recorder, in: set))
    }

    func testEverythingShowsUntilTheServerAnswers() {
        XCTAssertTrue(CompanionFeatures.isOn(.learning, in: nil))
    }

    func testReadsTheFeaturesRoute() throws {
        XCTAssertEqual(CompanionFeatures.request.method, "GET")
        XCTAssertEqual(CompanionFeatures.request.path, "/api/v1/features")
        let data = Data(#"{"features":[{"key":"learning","name":"Flashcards and Learn","description":"Study","enabled":false}]}"#.utf8)
        let decoded = try CompanionFeatures.request.decoding.decode(data)
        XCTAssertFalse(CompanionFeatures.isOn(.learning, in: decoded))
    }
}
