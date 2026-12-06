import XCTest
@testable import VesperCore

final class AppleMapsHandoffTests: XCTestCase {
    private let pearl = MapAnchorLogic.Coordinate(lat: 45.5267, lng: -122.6821)
    private let powells = MapAnchorLogic.Coordinate(lat: 45.523064, lng: -122.681419)
    private let airport = MapAnchorLogic.Coordinate(lat: 45.5898, lng: -122.5951)

    private func queryItems(_ url: URL?) -> [URLQueryItem] {
        guard let url, let components = URLComponents(url: url, resolvingAgainstBaseURL: false) else { return [] }
        return components.queryItems ?? []
    }

    func testSingleStopRoutesFromCurrentLocationInSelectedMode() {
        let url = AppleMapsHandoff.directionsURL(through: [pearl], mode: .walking)
        XCTAssertEqual(
            url?.absoluteString,
            "https://maps.apple.com/directions?destination=45.526700,-122.682100&mode=walking"
        )
    }

    func testEveryTransportModeReachesMaps() {
        for mode in AppleMapsHandoff.Mode.allCases {
            let items = queryItems(AppleMapsHandoff.directionsURL(through: [pearl], mode: mode))
            XCTAssertEqual(items.first(where: { $0.name == "mode" })?.value, mode.rawValue)
        }
        XCTAssertEqual(AppleMapsHandoff.Mode.transit.rawValue, "transit")
    }

    func testNilModeLeavesTransportToMapsDefault() {
        let items = queryItems(AppleMapsHandoff.directionsURL(through: [pearl], mode: nil))
        XCTAssertFalse(items.contains(where: { $0.name == "mode" }))
    }

    func testMultipleStopsBecomeOrderedWaypointsEndingAtLastStop() {
        let items = queryItems(AppleMapsHandoff.directionsURL(through: [pearl, powells, airport], mode: .driving))
        XCTAssertEqual(items.map(\.name), ["destination", "waypoint", "waypoint", "mode"])
        XCTAssertEqual(items[0].value, "45.589800,-122.595100")
        XCTAssertEqual(items[1].value, "45.526700,-122.682100")
        XCTAssertEqual(items[2].value, "45.523064,-122.681419")
        XCTAssertFalse(items.contains(where: { $0.name == "source" }))
    }

    func testExplicitSourceStartsTheRoute() {
        let items = queryItems(AppleMapsHandoff.directionsURL(through: [airport], mode: nil, from: pearl))
        XCTAssertEqual(items.map(\.name), ["source", "destination"])
        XCTAssertEqual(items[0].value, "45.526700,-122.682100")
    }

    func testNoStopsMeansNoURL() {
        XCTAssertNil(AppleMapsHandoff.directionsURL(through: [], mode: .driving))
    }

    func testRemainingStopsDropsEventsThatAlreadyEnded() {
        let now = APIDate.parse("2026-12-06T20:00:00Z")!
        let stops = [
            AppleMapsHandoff.TimedStop(coordinate: pearl, endISO: "2026-12-06T17:00:00Z", allDay: false),
            AppleMapsHandoff.TimedStop(coordinate: powells, endISO: "2026-12-06T20:00:00Z", allDay: false),
            AppleMapsHandoff.TimedStop(coordinate: airport, endISO: "2026-12-06T23:30:00Z", allDay: false),
        ]
        XCTAssertEqual(AppleMapsHandoff.remainingStops(stops, now: now), [airport])
    }

    func testRemainingStopsKeepsAllDayAndUndatedStopsInOrder() {
        let now = APIDate.parse("2026-12-06T20:00:00Z")!
        let stops = [
            AppleMapsHandoff.TimedStop(coordinate: pearl, endISO: "2026-12-06T00:00:00Z", allDay: true),
            AppleMapsHandoff.TimedStop(coordinate: powells, endISO: "", allDay: false),
            AppleMapsHandoff.TimedStop(coordinate: airport, endISO: "2026-12-07T01:00:00Z", allDay: false),
        ]
        XCTAssertEqual(AppleMapsHandoff.remainingStops(stops, now: now), [pearl, powells, airport])
    }
}
