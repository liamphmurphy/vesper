import XCTest
@testable import VesperCore

final class MapAnchorLogicTests: XCTestCase {
    private let portlandHome = SavedPlace(
        id: "home-1",
        label: "Home",
        kind: "home",
        locationTitle: "Pearl District",
        address: "1100 NW Glisan St, Portland, OR",
        lat: 45.5267,
        lng: -122.6821
    )

    private let seattleHotel = SavedPlace(
        id: "stay-1",
        label: "Hotel Monaco Seattle",
        kind: "stay",
        locationTitle: "Kimpton Hotel Monaco",
        address: "1101 4th Ave, Seattle, WA",
        lat: 47.6069,
        lng: -122.3336,
        activeFrom: "2026-12-12",
        activeTo: "2026-12-15"
    )

    func testTier1DatedStayWinsOverHome() {
        let ev = CalendarEvent(
            id: "ev-1",
            title: "Seattle Coffee",
            location: "Seattle, WA",
            locationTitle: "Victrola Coffee",
            locationLat: 47.6152,
            locationLng: -122.3208
        )
        let anchor = MapAnchorLogic.resolveDayAnchor(
            dayKey: "2026-12-13",
            isToday: false,
            events: [ev],
            savedPlaces: [portlandHome, seattleHotel]
        )
        XCTAssertEqual(anchor.source, .datedStay)
        XCTAssertEqual(anchor.label, "Hotel Monaco Seattle")
        XCTAssertEqual(anchor.coordinate?.lat, 47.6069)
    }

    func testTier2CalendarLodgingAutoDetected() {
        let hotelEvent = CalendarEvent(
            id: "ev-hotel",
            title: "Check-in: Kimpton Hotel Monaco",
            location: "1101 4th Ave, Seattle, WA",
            locationTitle: "Kimpton Hotel Monaco",
            locationLat: 47.6069,
            locationLng: -122.3336,
            allDay: true
        )
        let anchor = MapAnchorLogic.resolveDayAnchor(
            dayKey: "2026-12-20",
            isToday: false,
            events: [hotelEvent],
            savedPlaces: [portlandHome]
        )
        XCTAssertEqual(anchor.source, .calendarLodging)
        XCTAssertEqual(anchor.label, "Kimpton Hotel Monaco")
    }

    func testTier3OutOfTownGuardrailUsesCurrentLocationToday() {
        let seattleEvent = CalendarEvent(
            id: "ev-sea",
            title: "Client Lunch",
            location: "Seattle, WA",
            locationLat: 47.6097,
            locationLng: -122.3331
        )
        let curSeattle = MapAnchorLogic.Coordinate(lat: 47.6101, lng: -122.3421)
        let anchor = MapAnchorLogic.resolveDayAnchor(
            dayKey: "2026-12-22",
            isToday: true,
            events: [seattleEvent],
            savedPlaces: [portlandHome],
            currentLocation: curSeattle
        )
        XCTAssertEqual(anchor.source, .currentLocation)
        XCTAssertEqual(anchor.coordinate, curSeattle)
    }

    func testTier3OutOfTownFutureDaySkipsHome() {
        let seattleEvent = CalendarEvent(
            id: "ev-sea",
            title: "Client Lunch",
            location: "Seattle, WA",
            locationLat: 47.6097,
            locationLng: -122.3331
        )
        let anchor = MapAnchorLogic.resolveDayAnchor(
            dayKey: "2026-12-25",
            isToday: false,
            events: [seattleEvent],
            savedPlaces: [portlandHome]
        )
        XCTAssertEqual(anchor.source, .firstStopOutOfTown)
        XCTAssertNil(anchor.coordinate)
    }

    func testTier4LocalEventsUseHome() {
        let localEvent = CalendarEvent(
            id: "ev-pdx",
            title: "Dentist Checkup",
            location: "1140 NW Everett St, Portland, OR",
            locationLat: 45.5248,
            locationLng: -122.6826
        )
        let anchor = MapAnchorLogic.resolveDayAnchor(
            dayKey: "2026-12-05",
            isToday: true,
            events: [localEvent],
            savedPlaces: [portlandHome]
        )
        XCTAssertEqual(anchor.source, .home)
        XCTAssertEqual(anchor.label, "Home")
    }

    func testVirtualLocationDetection() {
        XCTAssertTrue(MapAnchorLogic.isVirtualLocation("https://zoom.us/j/123456"))
        XCTAssertTrue(MapAnchorLogic.isVirtualLocation("Google Meet"))
        XCTAssertFalse(MapAnchorLogic.isVirtualLocation("345 SE Taylor St, Portland, OR"))
    }

    func testOptimizeStopOrderMinimizesBacktracking() {
        let origin = MapAnchorLogic.Coordinate(lat: 45.52, lng: -122.68)
        let stops: [(String, MapAnchorLogic.Coordinate)] = [
            ("Far", MapAnchorLogic.Coordinate(lat: 45.60, lng: -122.60)),
            ("Near", MapAnchorLogic.Coordinate(lat: 45.525, lng: -122.675)),
            ("Mid", MapAnchorLogic.Coordinate(lat: 45.55, lng: -122.65)),
        ]
        let ordered = MapAnchorLogic.optimizeStopOrder(stops, origin: origin) { $0.1 }
        XCTAssertEqual(ordered.map(\.0), ["Near", "Mid", "Far"])
    }
}
